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

pub struct SppTransport {
    write_tx: mpsc::Sender<Vec<u8>>,
    rx: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    connected: Arc<AtomicBool>,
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
            // Safety: both fds are fresh, owned duplicates from `socket`/`dup`.
            let mut writer = unsafe { std::fs::File::from_raw_fd(fd) };
            let mut reader = unsafe { std::fs::File::from_raw_fd(read_fd) };

            let connected = Arc::new(AtomicBool::new(true));
            let (write_tx, write_rx) = mpsc::channel::<Vec<u8>>();
            let (rx_tx, rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();

            let writer_connected = connected.clone();
            std::thread::spawn(move || {
                while let Ok(data) = write_rx.recv() {
                    if writer.write_all(&data).is_err() {
                        break;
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
                            while let Some(frame) = take_frame(&mut pending) {
                                if rx_tx.send(frame).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                }
                reader_connected.store(false, Ordering::SeqCst);
            });

            tracing::info!("SPP connected to {}", fmt_addr(&bdaddr));
            Ok(Self {
                write_tx,
                rx,
                connected,
            })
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
        self.write_tx
            .send(data.to_vec())
            .map_err(|_| TransportError::Disconnected)
    }

    pub async fn next_notification(&mut self) -> Result<Vec<u8>, TransportError> {
        self.rx.recv().await.ok_or(TransportError::Disconnected)
    }

    pub async fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }
}
