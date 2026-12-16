use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::Duration;

use btleplug::api::{
    Central, Manager as _, Peripheral as _, PeripheralProperties, ScanFilter, WriteType,
};
use btleplug::platform::{Adapter, Manager, Peripheral, PeripheralId};
use futures::StreamExt;
use uuid::Uuid;

use crate::{spp::SppTransport, DeviceMatch, DeviceTransport, TransportError, TransportKind};

const SCAN_TIMEOUT: Duration = Duration::from_secs(20);
const SCAN_POLL: Duration = Duration::from_millis(500);
/// Time a single connect may take once a device is found, on top of the scan
/// window. Covers the slowest path, an SPP page (up to ~20 s).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long to re-read a peripheral's properties looking for its advertised
/// name when only the shared control service has matched so far. Several
/// models share that service, and the name (in the scan response) can lag the
/// advertisement proper, so a service-only match made before the name lands
/// can claim the wrong model for the whole session.
const NAME_RESOLVE_TIMEOUT: Duration = Duration::from_secs(2);
const NAME_RESOLVE_POLL: Duration = Duration::from_millis(250);

/// Devices found to lack the control service, kept for the life of the process so later
/// attempts don't connect them again (each try pages the earbuds' classic audio device).
/// Keyed by `PeripheralId`, not address: CoreBluetooth hides MACs and reports every
/// peripheral as `00:00:00:00:00:00`, so one rejection would hide them all.
static NOT_CONTROL: Mutex<BTreeSet<PeripheralId>> = Mutex::new(BTreeSet::new());

pub struct GattTransport {
    peripheral: Peripheral,
    write_char: btleplug::api::Characteristic,
    rx: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
    _notif_task: tokio::task::JoinHandle<()>,
}

impl GattTransport {
    /// Connect to a single known device.
    pub async fn connect(device: DeviceMatch<'_>) -> Result<DeviceTransport, TransportError> {
        Self::connect_any(std::slice::from_ref(&device))
            .await
            .map(|(t, _)| t)
    }

    /// Scan for any of the provided devices and connect to the first one found.
    /// Returns the transport and the index of the matched entry.
    pub async fn connect_any(
        devices: &[DeviceMatch<'_>],
    ) -> Result<(DeviceTransport, usize), TransportError> {
        let adapter = get_adapter().await?;
        // Names of non-matching devices seen along the way, reported on failure.
        let mut nearby = BTreeSet::new();
        // Matching devices that turned out not to be the control device.
        let mut rejected = NOT_CONTROL.lock().map(|s| s.clone()).unwrap_or_default();

        // Check cached/bonded peripherals first — the device may already be known to the
        // adapter and not actively advertising, so a fresh scan would time out.
        // A candidate that matches by service but fails to connect is not
        // fatal yet: another candidate of the same pass may still reach the
        // same hardware (the Bass BC1's SPP fallback after its BLE peripheral
        // fails to open). Once the whole pass has failed, end the attempt with
        // that error so the caller retries promptly: the address is in
        // `rejected`, so scanning on would just wait out SCAN_TIMEOUT.
        let mut last_error: Option<TransportError> = None;
        tracing::info!("checking cached peripherals for any known Baseus device…");
        // No name wait on the cached pass: no scan is running yet, so a name
        // that hasn't arrived won't arrive by re-reading — defer unnamed
        // service-only matches to the scan pass below, where the name wait
        // applies, rather than finalizing the (possibly wrong) entry here.
        let cached = find_matches(
            &adapter,
            devices,
            &mut nearby,
            &rejected,
            UnnamedServiceMatch::Defer,
        )
        .await
        .unwrap_or_default();
        for (p, idx, by_service) in cached {
            tracing::info!("found {} in adapter cache", devices[idx].name);
            match try_candidate(p, devices[idx], by_service, &mut rejected).await {
                Ok(Some(transport)) => return Ok((transport, idx)),
                Ok(None) => {}
                Err(e) => last_error = Some(e),
            }
        }
        if let Some(e) = last_error.take() {
            return Err(e);
        }

        // Scan unfiltered. A ScanFilter with service UUIDs becomes a BlueZ discovery
        // filter, which matches only the advertisement proper — and these earbuds put
        // their service UUID in the scan response, so filtering hides them entirely.
        // Identification happens in `match_index` instead, once the device is visible.
        tracing::info!("starting BLE scan for any known Baseus device…");
        // A scan that cannot start almost always means the radio is off or missing.
        adapter
            .start_scan(ScanFilter::default())
            .await
            .map_err(|e| TransportError::AdapterUnavailable(e.to_string()))?;

        // The window bounds the search only. A connect that has started gets its
        // own CONNECT_TIMEOUT, so earbuds found at the end of the window aren't
        // cut off halfway and reported as "not found".
        let deadline = tokio::time::Instant::now() + SCAN_TIMEOUT;
        let result = 'scan: loop {
            let search = tokio::time::timeout_at(deadline, async {
                loop {
                    let candidates = find_matches(
                        &adapter,
                        devices,
                        &mut nearby,
                        &rejected,
                        UnnamedServiceMatch::WaitForName,
                    )
                    .await
                    .map_err(|e| TransportError::ConnectionFailed(e.to_string()))?;
                    if !candidates.is_empty() {
                        return Ok(candidates);
                    }
                    tokio::time::sleep(SCAN_POLL).await;
                }
            })
            .await;
            let candidates = match search {
                Ok(Ok(candidates)) => candidates,
                Ok(Err(e)) => break Err(e),
                Err(_) => {
                    break Err(TransportError::DeviceNotFound {
                        nearby: nearby.into_iter().collect(),
                    })
                }
            };
            for (p, idx, by_service) in candidates {
                adapter.stop_scan().await.ok();
                let attempt = try_candidate(p, devices[idx], by_service, &mut rejected);
                match connect_within(CONNECT_TIMEOUT, devices[idx].name, attempt).await {
                    Ok(Some(transport)) => break 'scan Ok((transport, idx)),
                    Ok(None) => {}
                    Err(e) => last_error = Some(e),
                }
                adapter.start_scan(ScanFilter::default()).await.ok();
            }
            if let Some(e) = last_error.take() {
                break Err(e);
            }
        };
        adapter.stop_scan().await.ok();
        result
    }

    pub async fn send(&mut self, data: &[u8]) -> Result<(), TransportError> {
        self.peripheral
            .write(&self.write_char, data, WriteType::WithResponse)
            .await
            .map_err(|e| TransportError::Io(e.to_string()))
    }

    pub async fn next_notification(&mut self) -> Result<Vec<u8>, TransportError> {
        self.rx.recv().await.ok_or(TransportError::Disconnected)
    }

    pub async fn is_connected(&self) -> bool {
        self.peripheral.is_connected().await.unwrap_or(false)
    }
}

/// Run one connect attempt under its own time limit, so a device found late in
/// the scan window still gets the time it needs, and a hung connect still ends.
async fn connect_within<T>(
    limit: Duration,
    name: &str,
    attempt: impl std::future::Future<Output = Result<Option<T>, TransportError>>,
) -> Result<Option<T>, TransportError> {
    tokio::time::timeout(limit, attempt)
        .await
        .unwrap_or_else(|_| {
            Err(TransportError::ConnectionFailed(format!(
                "timed out connecting to {name}"
            )))
        })
}

async fn get_adapter() -> Result<Adapter, TransportError> {
    let manager = Manager::new()
        .await
        .map_err(|e| TransportError::AdapterUnavailable(e.to_string()))?;
    let adapters = manager
        .adapters()
        .await
        .map_err(|e| TransportError::AdapterUnavailable(e.to_string()))?;
    adapters
        .into_iter()
        .next()
        .ok_or_else(|| TransportError::AdapterUnavailable("no Bluetooth adapter".into()))
}

async fn connect_with_uuids(
    peripheral: Peripheral,
    device: DeviceMatch<'_>,
) -> Result<GattTransport, TransportError> {
    let DeviceMatch {
        name: device_name,
        notify_uuid,
        write_uuid,
        ..
    } = device;
    tracing::info!("found {device_name}, opening GATT connection…");
    #[cfg(target_os = "linux")]
    let was_connected = peripheral.is_connected().await.unwrap_or(false);
    peripheral
        .connect()
        .await
        .map_err(|e| TransportError::ConnectionFailed(format!("connect(): {e}")))?;

    tracing::info!("connected, discovering services…");
    peripheral
        .discover_services()
        .await
        .map_err(|e| TransportError::ConnectionFailed(format!("discover_services(): {e}")))?;

    let chars = peripheral.characteristics();
    tracing::debug!(
        "discovered {} characteristics: {:?}",
        chars.len(),
        chars.iter().map(|c| c.uuid.to_string()).collect::<Vec<_>>()
    );

    let n_uuid = Uuid::parse_str(notify_uuid).unwrap();
    let w_uuid = Uuid::parse_str(write_uuid).unwrap();

    let notify_char = chars
        .iter()
        .find(|c| c.uuid == n_uuid)
        .ok_or_else(|| {
            tracing::error!("notify characteristic {notify_uuid} not found");
            TransportError::ServiceNotFound
        })?
        .clone();

    let write_char = chars
        .iter()
        .find(|c| c.uuid == w_uuid)
        .ok_or_else(|| {
            tracing::error!("write characteristic {write_uuid} not found");
            TransportError::ServiceNotFound
        })?
        .clone();

    // BlueZ keeps the LE link up after the process that opened it exits, and the earbuds
    // send nothing on a link they already had: no battery report, so no model detection
    // either. Start a fresh link, now that this is known to be the control device and
    // not the classic audio one.
    #[cfg(target_os = "linux")]
    if was_connected {
        tracing::info!("link left open by an earlier session, reconnecting…");
        peripheral
            .disconnect()
            .await
            .map_err(|e| TransportError::ConnectionFailed(format!("disconnect(): {e}")))?;
        peripheral
            .connect()
            .await
            .map_err(|e| TransportError::ConnectionFailed(format!("connect(): {e}")))?;
        peripheral
            .discover_services()
            .await
            .map_err(|e| TransportError::ConnectionFailed(format!("discover_services(): {e}")))?;
    }

    tracing::info!("subscribing to notify characteristic…");
    peripheral
        .subscribe(&notify_char)
        .await
        .map_err(|e| TransportError::ConnectionFailed(format!("subscribe(): {e}")))?;

    let mut notif_stream = peripheral
        .notifications()
        .await
        .map_err(|e| TransportError::ConnectionFailed(e.to_string()))?;

    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let notif_task = tokio::spawn(async move {
        while let Some(n) = notif_stream.next().await {
            if tx.send(n.value).is_err() {
                break;
            }
        }
    });

    tracing::info!("GATT fully connected to {device_name}");
    Ok(GattTransport {
        peripheral,
        write_char,
        rx,
        _notif_task: notif_task,
    })
}

/// Connect to one matching peripheral. `Ok(None)` means move on to the next match: a
/// name match can be the earbuds' classic audio device, which BlueZ lists beside the LE
/// one under the same name. It has no control service, or can't be paged at all when out
/// of range, so any failure of a name-only match skips it instead of ending the search.
/// Skipped devices are remembered in `rejected`, and left as they are: they carry the audio.
///
/// A by-service GATT failure is the one `Err` case: the caller records it and
/// keeps trying the pass's remaining candidates (e.g. the BC1's SPP fallback entry
/// after its LE peripheral fails to open) instead of aborting the search on
/// the first failure; the error surfaces only when nothing connects. The
/// address joins `rejected` for this attempt only — the next `connect_any`
/// call retries it, nothing is permanently blacklisted by a failed open.
async fn try_candidate(
    peripheral: Peripheral,
    device: DeviceMatch<'_>,
    by_service: bool,
    rejected: &mut BTreeSet<PeripheralId>,
) -> Result<Option<DeviceTransport>, TransportError> {
    let id = peripheral.id();
    // SPP models (Bass BC1) have no GATT control service to discover: the
    // peripheral btleplug found by name/service is the classic device, and
    // the control channel is an RFCOMM socket to its address. A failed page
    // just means "not the reachable control device" — skip it like a
    // name-only GATT miss instead of aborting the whole search.
    if device.kind == TransportKind::Spp {
        // The connect pages the device with blocking socket calls (up to
        // ~20 s), so keep it off the async executor: on `spawn_blocking` the
        // scan timeout and every other task stay responsive while it runs.
        // (The blocking task itself can't be cancelled when the scan window
        // lapses; it ends on its own bounded wait and is simply dropped.)
        let bdaddr = peripheral.address().into_inner();
        let joined = tokio::task::spawn_blocking(move || SppTransport::connect(bdaddr)).await;
        return match joined {
            Ok(Ok(transport)) => Ok(Some(DeviceTransport::Spp(transport))),
            Ok(Err(e)) => {
                tracing::info!("{id:?} is not reachable over SPP ({e}), trying the next match");
                rejected.insert(id);
                Ok(None)
            }
            Err(e) => {
                tracing::info!("SPP connect task for {id:?} failed ({e}), trying the next match");
                rejected.insert(id);
                Ok(None)
            }
        };
    }
    match connect_with_uuids(peripheral, device).await {
        Ok(transport) => Ok(Some(DeviceTransport::Ble(transport))),
        Err(e) if !by_service || matches!(e, TransportError::ServiceNotFound) => {
            tracing::info!("{id:?} is not the control device ({e}), trying the next match");
            if matches!(e, TransportError::ServiceNotFound) {
                if let Ok(mut known) = NOT_CONTROL.lock() {
                    known.insert(id.clone());
                }
            }
            rejected.insert(id);
            Ok(None)
        }
        Err(e) => {
            tracing::info!(
                "{id:?} matched by service but failed to open ({e}), trying the next match"
            );
            rejected.insert(id);
            Err(e)
        }
    }
}

/// Cached peripherals matching any entry, with the entry's index and whether the service
/// UUID matched: those advertising the control service first, then name-only matches. Names of the peripherals that did not
/// match are added to `nearby`.
///
/// What to do with a peripheral that matched the shared control service
/// while its advertised name hasn't arrived yet: the service covers several
/// models, and the name that tells them apart (e.g. the BC1's LE peripheral)
/// travels in the scan response, which can land after the advertisement
/// proper. Finalizing the service-only entry before it arrives would claim a
/// newly discovered BC1 as the first BP1 entry for the whole session.
#[derive(Clone, Copy, PartialEq, Eq)]
enum UnnamedServiceMatch {
    /// Re-read the peripheral's properties for a bounded while waiting for
    /// the name, then accept the service-only match if none shows up.
    WaitForName,
    /// Skip the peripheral this pass (pre-scan cached pass), leaving it to a
    /// later pass where the name wait applies.
    Defer,
}

/// `unnamed_service` decides how service-only matches without an advertised
/// name are treated; see [`UnnamedServiceMatch`].
async fn find_matches(
    adapter: &Adapter,
    devices: &[DeviceMatch<'_>],
    nearby: &mut BTreeSet<String>,
    rejected: &BTreeSet<PeripheralId>,
    unnamed_service: UnnamedServiceMatch,
) -> btleplug::Result<Vec<(Peripheral, usize, bool)>> {
    let mut by_service = Vec::new();
    let mut by_name = Vec::new();
    for p in adapter.peripherals().await? {
        if rejected.contains(&p.id()) {
            continue;
        }
        let Ok(Some(mut props)) = p.properties().await else {
            continue;
        };
        tracing::debug!(
            "peripheral {:?} name={:?} services={:?}",
            p.id(),
            props.local_name,
            props.services
        );
        let mut matched = match_index(devices, &props);
        let name_missing = props
            .local_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .is_none();
        if name_missing && matched.is_some_and(|(_, by_service)| by_service) {
            if unnamed_service == UnnamedServiceMatch::Defer {
                continue;
            }
            let deadline = tokio::time::Instant::now() + NAME_RESOLVE_TIMEOUT;
            while tokio::time::Instant::now() < deadline {
                tokio::time::sleep(NAME_RESOLVE_POLL).await;
                let Ok(Some(fresh)) = p.properties().await else {
                    continue;
                };
                let name_arrived = fresh
                    .local_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .is_some();
                if name_arrived {
                    tracing::debug!(
                        "peripheral {:?} name arrived during resolve wait: {:?}",
                        p.id(),
                        fresh.local_name
                    );
                    props = fresh;
                    matched = match_index(devices, &props);
                    break;
                }
            }
        }
        match matched {
            Some((idx, true)) => by_service.push((p, idx, true)),
            Some((idx, false)) => by_name.push((p, idx, false)),
            None => {
                if let Some(name) = props.local_name.map(|n| n.trim().to_string()) {
                    if !name.is_empty() {
                        nearby.insert(name);
                    }
                }
            }
        }
    }
    by_service.extend(by_name);
    Ok(by_service)
}

/// Match a peripheral against the known-device table.
///
/// The advertised service UUID is checked first: it is part of the advertisement
/// proper, so every backend sees it. The name lives in the scan response, which
/// BlueZ surfaces only intermittently, so it is a fallback rather than the key.
/// Returns the entry's index and whether the service UUID (rather than the name) matched.
fn match_index(devices: &[DeviceMatch<'_>], props: &PeripheralProperties) -> Option<(usize, bool)> {
    let local = props.local_name.as_deref().map(str::trim);
    let by_service = |d: &DeviceMatch<'_>| {
        d.kind == TransportKind::Ble
            && Uuid::parse_str(d.service_uuid).is_ok_and(|want| props.services.contains(&want))
    };
    // 1. Exact service + name. Several models share the BP1 GATT service, so
    //    when the advertised name is present it must win over an earlier
    //    same-service entry (e.g. the BC1's LE peripheral, named "Bass BC1",
    //    must not be claimed by the BP1 Pro entries).
    if let Some(local) = local {
        if let Some(idx) = devices
            .iter()
            .position(|d| by_service(d) && d.name.eq_ignore_ascii_case(local))
        {
            return Some((idx, true));
        }
    }
    // 2. Service only (BLE). SPP entries must not match this way: the Serial
    //    Port profile UUID is generic to every classic headset, so it would
    //    match unrelated earbuds — SPP models are matched by name only.
    if let Some(idx) = devices.iter().position(by_service) {
        return Some((idx, true));
    }
    // 3. Name only, any transport.
    let local = local?;
    devices
        .iter()
        .position(|d| d.name.eq_ignore_ascii_case(local))
        .map(|idx| (idx, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const SERVICE: &str = "53527aa4-29f7-ae11-4e74-997334782568";
    const SERIAL_PORT: &str = "00001101-0000-1000-8000-00805f9b34fb";

    /// Mirrors the registry `device.rs` builds: BP1 Pro entries first, then
    /// the BC1's BLE entry, then its SPP fallback.
    fn devices() -> Vec<DeviceMatch<'static>> {
        vec![
            DeviceMatch {
                name: "Bass BP1 Pro",
                service_uuid: SERVICE,
                notify_uuid: "",
                write_uuid: "",
                kind: TransportKind::Ble,
            },
            DeviceMatch {
                name: "Bass BC1",
                service_uuid: SERVICE,
                notify_uuid: "",
                write_uuid: "",
                kind: TransportKind::Ble,
            },
            DeviceMatch {
                name: "Baseus Bass BC1",
                service_uuid: SERIAL_PORT,
                notify_uuid: "",
                write_uuid: "",
                kind: TransportKind::Spp,
            },
        ]
    }

    fn props(name: Option<&str>, services: &[&str]) -> PeripheralProperties {
        PeripheralProperties {
            address: btleplug::api::BDAddr::default(),
            address_type: None,
            local_name: name.map(str::to_string),
            tx_power_level: None,
            rssi: None,
            manufacturer_data: HashMap::new(),
            service_data: HashMap::new(),
            services: services
                .iter()
                .map(|s| Uuid::parse_str(s).unwrap())
                .collect(),
            class: None,
        }
    }

    #[tokio::test]
    async fn slow_connect_within_its_limit_completes() {
        let got = connect_within(Duration::from_millis(500), "Bass BP1 Pro", async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            Ok(Some(7))
        })
        .await;
        assert!(matches!(got, Ok(Some(7))));
    }

    #[tokio::test]
    async fn hung_connect_is_a_connect_failure_naming_the_device() {
        let hung = std::future::pending::<Result<Option<()>, TransportError>>();
        let got = connect_within(Duration::from_millis(50), "Bass BP1 Pro", hung).await;
        assert!(matches!(
            got,
            Err(TransportError::ConnectionFailed(msg)) if msg.contains("Bass BP1 Pro")
        ));
    }

    #[test]
    fn bc1_name_and_shared_service_beats_earlier_bp1_entry() {
        // The BC1's LE peripheral carries the BP1 family's service: with its
        // name present it must resolve to the BC1 entry, not the first
        // same-service BP1 Pro entry.
        let devices = devices();
        assert_eq!(
            match_index(&devices, &props(Some("Bass BC1"), &[SERVICE])),
            Some((1, true))
        );
    }

    #[test]
    fn service_only_without_name_falls_back_to_first_service_entry() {
        let devices = devices();
        assert_eq!(
            match_index(&devices, &props(None, &[SERVICE])),
            Some((0, true))
        );
    }

    #[test]
    fn spp_entry_matches_by_classic_name_only() {
        // The Serial Port UUID is generic, so the SPP entry must not claim a
        // peripheral by service — only by its classic name.
        let devices = devices();
        assert_eq!(
            match_index(&devices, &props(Some("baseus bass bc1"), &[SERIAL_PORT])),
            Some((2, false))
        );
        assert_eq!(
            match_index(&devices, &props(Some("Baseus Bass BC1"), &[])),
            Some((2, false))
        );
    }

    #[test]
    fn unrelated_peripheral_does_not_match() {
        let devices = devices();
        assert_eq!(
            match_index(&devices, &props(Some("Other Buds"), &[SERVICE])),
            Some((0, true))
        );
        assert_eq!(match_index(&devices, &props(Some("Other Buds"), &[])), None);
        assert_eq!(match_index(&devices, &props(None, &[])), None);
    }
}
