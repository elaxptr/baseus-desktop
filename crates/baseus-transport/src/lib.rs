#![allow(async_fn_in_trait)]

use std::collections::VecDeque;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("Bluetooth adapter unavailable: {0}")]
    AdapterUnavailable(String),
    #[error("connection failed: {0}")]
    ConnectionFailed(String),
    /// No known device turned up within the scan window. `nearby` lists the
    /// advertised names of every other device seen, so the caller can spot an
    /// unsupported model instead of retrying silently.
    #[error("no known device found within scan window ({} other device(s) seen)", nearby.len())]
    DeviceNotFound { nearby: Vec<String> },
    #[error("Bluetooth service or characteristic not found on device")]
    ServiceNotFound,
    #[error("I/O error: {0}")]
    Io(String),
    #[error("disconnected")]
    Disconnected,
}

/// Abstraction over a BLE GATT notification channel.
/// The real implementation is `win::ble::GattTransport` (btleplug-backed).
/// `MockTransport` is available for unit tests.
pub trait BluetoothTransport: Send {
    /// Connect to the named BLE peripheral and subscribe to its notify characteristic.
    async fn connect(device_name: &str) -> Result<Self, TransportError>
    where
        Self: Sized;

    /// Write a raw command frame to the write characteristic.
    async fn send(&mut self, data: &[u8]) -> Result<(), TransportError>;

    /// Await the next GATT notification from the device.
    async fn next_notification(&mut self) -> Result<Vec<u8>, TransportError>;
}

/// In-process mock for testing. Pre-load `rx_queue` with raw notification bytes.
/// `tx_log` records every outgoing write for assertion.
pub struct MockTransport {
    pub rx_queue: VecDeque<Vec<u8>>,
    pub tx_log: Vec<Vec<u8>>,
}

impl MockTransport {
    pub fn new() -> Self {
        Self {
            rx_queue: VecDeque::new(),
            tx_log: Vec::new(),
        }
    }

    pub fn push_rx(&mut self, packet: Vec<u8>) {
        self.rx_queue.push_back(packet);
    }
}

impl Default for MockTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl BluetoothTransport for MockTransport {
    async fn connect(_device_name: &str) -> Result<Self, TransportError> {
        Ok(Self::new())
    }

    async fn send(&mut self, data: &[u8]) -> Result<(), TransportError> {
        self.tx_log.push(data.to_vec());
        Ok(())
    }

    async fn next_notification(&mut self) -> Result<Vec<u8>, TransportError> {
        self.rx_queue
            .pop_front()
            .ok_or(TransportError::Disconnected)
    }
}

/// How to recognise and talk to one earbud model.
///
/// `service_uuid` is the match key: it is carried in the advertisement itself, so it
/// is visible on every backend. `name` is only a fallback for devices whose service
/// UUID is missing from the advertisement, and is compared case-insensitively.
#[derive(Debug, Clone, Copy)]
pub struct DeviceMatch<'a> {
    pub name: &'a str,
    pub service_uuid: &'a str,
    pub notify_uuid: &'a str,
    pub write_uuid: &'a str,
    /// Which wire carries the control protocol for this model.
    pub kind: TransportKind,
}

/// Control-channel kind for a model: BLE GATT (btleplug) or Classic SPP/RFCOMM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    Ble,
    Spp,
}

/// A connected control channel, whatever wire it arrived on. Both variants
/// present the same byte-stream interface (raw frames out, notifications in);
/// only discovery and framing of the underlying link differ.
pub enum DeviceTransport {
    Ble(win::ble::GattTransport),
    Spp(spp::SppTransport),
}

impl DeviceTransport {
    pub async fn send(&mut self, data: &[u8]) -> Result<(), TransportError> {
        match self {
            DeviceTransport::Ble(t) => t.send(data).await,
            DeviceTransport::Spp(t) => t.send(data).await,
        }
    }

    pub async fn next_notification(&mut self) -> Result<Vec<u8>, TransportError> {
        match self {
            DeviceTransport::Ble(t) => t.next_notification().await,
            DeviceTransport::Spp(t) => t.next_notification().await,
        }
    }

    pub async fn is_connected(&self) -> bool {
        match self {
            DeviceTransport::Ble(t) => t.is_connected().await,
            DeviceTransport::Spp(t) => t.is_connected().await,
        }
    }
}

pub mod spp;
pub mod win;
