//! Classic SPP (RFCOMM) transport, used as a fallback for models that also
//! speak SPP (currently the Bass BC1's classic device, see
//! `docs/protocol/bass-bc1.md`).
//!
//! Linux-only for now: it speaks RFCOMM directly over an `AF_BLUETOOTH`
//! stream socket to channel 1, which the kernel presents as a plain byte
//! stream — the same bytes the official Android app exchanges. On other
//! platforms connecting returns an error until a WinRT/CoreBluetooth SPP
//! backend exists.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

use crate::TransportError;

/// RFCOMM channel the family uses for control (DLCI 2/3 on the wire).
pub const SPP_CHANNEL: u8 = 1;

/// One queued SPP frame plus the oneshot the writer thread answers on, so
/// `send` only reports success once the bytes reached the socket.
type WriteRequest = (
    Vec<u8>,
    tokio::sync::oneshot::Sender<Result<(), TransportError>>,
);

pub struct SppTransport {
    write_tx: mpsc::Sender<WriteRequest>,
    rx: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    connected: Arc<AtomicBool>,
    /// Extra duplicate of the socket (Linux), kept solely so dropping the
    /// transport can `shutdown()` the socket and wake the reader thread out
    /// of its blocking `read`. Always `None` where SPP cannot connect.
    shutdown: Option<std::fs::File>,
}

impl SppTransport {
    #[cfg(target_os = "linux")]
    fn shutdown_socket(&self) {
        use std::os::unix::io::AsRawFd;

        if let Some(file) = &self.shutdown {
            // Socket-level (shared by every duplicate fd): the reader's
            // blocked `read` returns, and the writer's next write fails.
            unsafe { libc::shutdown(file.as_raw_fd(), libc::SHUT_RDWR) };
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn shutdown_socket(&self) {
        let _ = &self.shutdown;
    }
}

impl Drop for SppTransport {
    fn drop(&mut self) {
        self.connected.store(false, Ordering::SeqCst);
        // Wake the reader thread (blocked in `read` on its own duplicate fd)
        // so it and its descriptor don't outlive the transport; the writer
        // then exits on the closed write channel.
        self.shutdown_socket();
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::io::FromRawFd;

    const AF_BLUETOOTH: libc::c_int = 31;
    const BTPROTO_RFCOMM: libc::c_int = 3;

    #[repr(C)]
    struct SockaddrRc {
        rc_family: u16,
        rc_bdaddr: [u8; 6],
        rc_channel: u8,
    }

    impl SppTransport {
        /// Connect to `bdaddr` (display-order bytes, as in a `BDAddr`) over
        /// RFCOMM channel 1. The device must already be bonded/paired with
        /// this machine (the OS Bluetooth settings handle pairing, as with
        /// audio); the socket connect pages it like any other RFCOMM client.
        pub fn connect(bdaddr: [u8; 6]) -> Result<Self, TransportError> {
            // sockaddr_rc wants the address least-significant byte first.
            let mut wire_addr = bdaddr;
            wire_addr.reverse();
            let addr = SockaddrRc {
                rc_family: AF_BLUETOOTH as u16,
                rc_bdaddr: wire_addr,
                rc_channel: SPP_CHANNEL,
            };

            let fd = unsafe { libc::socket(AF_BLUETOOTH, libc::SOCK_STREAM, BTPROTO_RFCOMM) };
            if fd < 0 {
                return Err(TransportError::Io(format!(
                    "socket(AF_BLUETOOTH): {}",
                    std::io::Error::last_os_error()
                )));
            }
            let ret = unsafe {
                libc::connect(
                    fd,
                    &addr as *const SockaddrRc as *const libc::sockaddr,
                    std::mem::size_of::<SockaddrRc>() as libc::socklen_t,
                )
            };
            if ret < 0 {
                let os_err = std::io::Error::last_os_error();
                // Bluetooth RFCOMM connect() commonly returns EINPROGRESS even
                // on a blocking socket: completion is signalled by poll()
                // returning POLLOUT, with the real result in SO_ERROR.
                let completed =
                    os_err.raw_os_error() == Some(libc::EINPROGRESS) && wait_connected(fd).is_ok();
                if !completed {
                    let err = if os_err.raw_os_error() == Some(libc::EINPROGRESS) {
                        std::io::Error::last_os_error()
                    } else {
                        os_err
                    };
                    unsafe { libc::close(fd) };
                    return Err(TransportError::ConnectionFailed(format!(
                        "RFCOMM connect to {}: channel {SPP_CHANNEL}: {err}",
                        fmt_addr(&bdaddr)
                    )));
                }
            }

            let read_fd = unsafe { libc::dup(fd) };
            if read_fd < 0 {
                let err = std::io::Error::last_os_error();
                unsafe { libc::close(fd) };
                return Err(TransportError::Io(format!("dup: {err}")));
            }
            let shutdown_fd = unsafe { libc::dup(fd) };
            if shutdown_fd < 0 {
                let err = std::io::Error::last_os_error();
                unsafe {
                    libc::close(fd);
                    libc::close(read_fd);
                }
                return Err(TransportError::Io(format!("dup: {err}")));
            }
            // Safety: all three fds are fresh, owned duplicates from
            // `socket`/`dup` of the same connection.
            let writer = unsafe { std::fs::File::from_raw_fd(fd) };
            let reader = unsafe { std::fs::File::from_raw_fd(read_fd) };
            let shutdown = unsafe { std::fs::File::from_raw_fd(shutdown_fd) };

            tracing::info!("SPP connected to {}", fmt_addr(&bdaddr));
            Ok(Self::from_files(writer, reader, shutdown))
        }

        /// Spawn the writer/reader threads over three duplicate handles of
        /// one socket: `writer` writes, `reader` reads, `shutdown` wakes the
        /// reader when the transport is dropped (see [`SppTransport`]'s
        /// `Drop` impl).
        fn from_files(
            mut writer: std::fs::File,
            mut reader: std::fs::File,
            shutdown: std::fs::File,
        ) -> Self {
            let connected = Arc::new(AtomicBool::new(true));
            let (write_tx, write_rx) = mpsc::channel::<WriteRequest>();
            let (rx_tx, rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();

            let writer_connected = connected.clone();
            std::thread::spawn(move || {
                while let Ok((data, reply)) = write_rx.recv() {
                    match writer.write_all(&data) {
                        Ok(()) => {
                            let _ = reply.send(Ok(()));
                        }
                        Err(e) => {
                            // Mark disconnected before answering, so the
                            // caller — which checks `is_connected` right
                            // after a failed send — sees the socket as down.
                            writer_connected.store(false, Ordering::SeqCst);
                            let _ = reply.send(Err(TransportError::Io(format!("SPP write: {e}"))));
                            break;
                        }
                    }
                }
                writer_connected.store(false, Ordering::SeqCst);
            });

            let reader_connected = connected.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 1024];
                let mut pending: Vec<u8> = Vec::new();
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            // SPP is a byte stream: one read can carry several
                            // frames (or half of one), unlike a GATT
                            // notification. Split it back into frames so the
                            // layer above sees the same unit it gets over BLE.
                            pending.extend_from_slice(&buf[..n]);
                            let mut receiver_gone = false;
                            while let Some(frame) = take_frame(&mut pending) {
                                if rx_tx.send(frame).is_err() {
                                    receiver_gone = true;
                                    break;
                                }
                            }
                            // Nobody is listening any more: exit the reader
                            // instead of looping back into `read`.
                            if receiver_gone {
                                break;
                            }
                        }
                    }
                }
                reader_connected.store(false, Ordering::SeqCst);
            });

            Self {
                write_tx,
                rx,
                connected,
                shutdown: Some(shutdown),
            }
        }
    }

    /// Wait for an in-progress RFCOMM connect to finish (up to 20 s of paging)
    /// and report its result via `SO_ERROR`.
    fn wait_connected(fd: libc::c_int) -> Result<(), TransportError> {
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLOUT,
            revents: 0,
        };
        let ret = unsafe { libc::poll(&mut pfd, 1, 20_000) };
        if ret <= 0 {
            return Err(TransportError::ConnectionFailed(format!(
                "RFCOMM connect timed out: {}",
                std::io::Error::last_os_error()
            )));
        }
        let mut so_error: libc::c_int = 0;
        let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        let ret = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_ERROR,
                &mut so_error as *mut libc::c_int as *mut libc::c_void,
                &mut len,
            )
        };
        if ret != 0 {
            return Err(TransportError::Io(format!(
                "getsockopt(SO_ERROR): {}",
                std::io::Error::last_os_error()
            )));
        }
        if so_error != 0 {
            return Err(TransportError::ConnectionFailed(format!(
                "RFCOMM connect failed: {}",
                std::io::Error::from_raw_os_error(so_error)
            )));
        }
        Ok(())
    }

    /// Total length (magic + opcode + payload) of a plain-family notification
    /// frame, by opcode. Every notification the BC1 sends is a short fixed
    /// frame; unknown opcodes default to the common 3-byte ack shape, and the
    /// resync in [`take_frame`] keeps the stream aligned regardless.
    fn plain_frame_len(cmd: u8) -> usize {
        match cmd {
            0x02 => 6,  // battery L/R
            0x12 => 15, // identity (MAC + trailing)
            0x19 => 7,  // firmware
            0x21 => 5,  // gesture slot state
            0x27 => 4,  // case battery
            0x80 => 9,  // case/connection event (BP1 family layout)
            _ => 3,
        }
    }

    /// Pop one complete plain frame (`AA cmd payload…`) from the stream
    /// buffer, or `None` if more bytes are needed. Bytes before the next
    /// `AA` magic are dropped (resync after a truncated/unknown frame).
    fn take_frame(buf: &mut Vec<u8>) -> Option<Vec<u8>> {
        if buf.first() != Some(&0xAA) {
            match buf.iter().position(|b| *b == 0xAA) {
                Some(pos) => {
                    buf.drain(..pos);
                }
                None => {
                    buf.clear();
                    return None;
                }
            }
        }
        if buf.len() < 2 {
            return None;
        }
        let expected = plain_frame_len(buf[1]);
        if buf.len() < expected {
            return None;
        }
        Some(buf.drain(..expected).collect())
    }

    fn fmt_addr(bdaddr: &[u8; 6]) -> String {
        bdaddr
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":")
    }

    #[cfg(test)]
    mod tests {
        use super::take_frame;

        fn drain_all(buf: &mut Vec<u8>) -> Vec<Vec<u8>> {
            let mut frames = Vec::new();
            while let Some(frame) = take_frame(buf) {
                frames.push(frame);
            }
            frames
        }

        #[test]
        fn splits_coalesced_frames() {
            // Status-dump burst tail as seen in one read: AA 21 … AA 53 00.
            let mut buf = vec![0xAA, 0x21, 0x00, 0x03, 0x03, 0xAA, 0x53, 0x00];
            assert_eq!(
                drain_all(&mut buf),
                vec![vec![0xAA, 0x21, 0x00, 0x03, 0x03], vec![0xAA, 0x53, 0x00]]
            );
        }

        #[test]
        fn waits_for_split_frames() {
            let mut buf = vec![0xAA, 0x02, 0x64];
            assert!(drain_all(&mut buf).is_empty());
            buf.extend_from_slice(&[0x00, 0x64, 0x01]);
            assert_eq!(
                drain_all(&mut buf),
                vec![vec![0xAA, 0x02, 0x64, 0x00, 0x64, 0x01]]
            );
        }

        #[test]
        fn resyncs_to_next_magic() {
            let mut buf = vec![0x12, 0x34, 0xAA, 0x23, 0x01];
            assert_eq!(drain_all(&mut buf), vec![vec![0xAA, 0x23, 0x01]]);
        }

        use std::fs::File;
        use std::io::{Read, Write};
        use std::os::unix::io::{AsRawFd, FromRawFd};
        use std::time::{Duration, Instant};

        /// A transport wired to one end of a Unix socketpair (standing in for
        /// the RFCOMM socket), with the other end as the "earbuds".
        fn pair_transport() -> (super::super::SppTransport, File) {
            let mut fds = [0; 2];
            let ret =
                unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, fds.as_mut_ptr()) };
            assert_eq!(ret, 0, "socketpair: {}", std::io::Error::last_os_error());
            let end = unsafe { File::from_raw_fd(fds[0]) };
            let peer = unsafe { File::from_raw_fd(fds[1]) };
            let transport = super::super::SppTransport::from_files(
                end.try_clone().unwrap(),
                end.try_clone().unwrap(),
                end.try_clone().unwrap(),
            );
            (transport, peer)
        }

        #[tokio::test]
        async fn send_delivers_frame_to_peer() {
            let (mut transport, mut peer) = pair_transport();
            transport.send(&[0xBA, 0x02]).await.unwrap();
            let mut buf = [0u8; 2];
            peer.read_exact(&mut buf).unwrap();
            assert_eq!(buf, [0xBA, 0x02]);
        }

        #[tokio::test]
        async fn send_reports_failure_when_peer_is_gone() {
            let (mut transport, peer) = pair_transport();
            drop(peer);
            assert!(transport.send(&[0xBA, 0x02]).await.is_err());
            assert!(!transport.is_connected().await);
        }

        #[tokio::test]
        async fn reader_exits_when_notification_receiver_is_gone() {
            let (mut transport, mut peer) = pair_transport();
            transport.rx.close();
            peer.write_all(&[0xAA, 0x02, 0x64, 0x00, 0x64, 0x01])
                .unwrap();
            // The reader marks the transport disconnected as it exits; the
            // writer stays parked on its channel, so this can only flip if
            // the reader left its loop instead of re-entering `read`.
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if !transport.is_connected().await {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("reader kept running after its receiver was dropped");
        }

        fn peer_sees_eof(peer: &File) -> bool {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let mut pfd = libc::pollfd {
                    fd: peer.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                if unsafe { libc::poll(&mut pfd, 1, 100) } > 0
                    && pfd.revents & (libc::POLLIN | libc::POLLHUP) != 0
                {
                    return true;
                }
                if Instant::now() >= deadline {
                    return false;
                }
            }
        }

        #[tokio::test]
        async fn drop_shuts_down_socket_under_blocked_reader() {
            let (transport, peer) = pair_transport();
            // The peer stays open and silent, so the reader is blocked in
            // `read`; dropping the transport must still shut the socket down.
            drop(transport);
            assert!(peer_sees_eof(&peer));
        }
    }
}

#[cfg(not(target_os = "linux"))]
impl SppTransport {
    pub fn connect(_bdaddr: [u8; 6]) -> Result<Self, TransportError> {
        Err(TransportError::ConnectionFailed(
            "SPP (Classic) transport is only available on Linux".into(),
        ))
    }
}

impl SppTransport {
    pub async fn send(&mut self, data: &[u8]) -> Result<(), TransportError> {
        // Queue the frame, then wait for the writer thread to confirm the
        // socket write itself: queueing alone used to report success for
        // frames the socket then rejected (broken pipe after a peer drop).
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        self.write_tx
            .send((data.to_vec(), reply_tx))
            .map_err(|_| TransportError::Disconnected)?;
        reply_rx.await.map_err(|_| TransportError::Disconnected)?
    }

    pub async fn next_notification(&mut self) -> Result<Vec<u8>, TransportError> {
        self.rx.recv().await.ok_or(TransportError::Disconnected)
    }

    pub async fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }
}
