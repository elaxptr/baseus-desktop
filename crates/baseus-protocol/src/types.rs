use serde::{Deserialize, Serialize};

use crate::framing::WireFormat;

pub mod ble_uuids {
    /// BP1 Pro ANC — confirmed via nRF Connect on physical unit.
    /// The BP1 Ultra exposes the very same service and characteristics.
    pub const SERVICE: &str = "53527aa4-29f7-ae11-4e74-997334782568";
    pub const WRITE: &str = "ee684b1a-1e9b-ed3e-ee55-f894667e92ac";
    pub const NOTIFY: &str = "654b749c-e37f-ae1f-ebab-40ca133e3690";
}

pub mod spp_uuids {
    /// Classic Serial Port profile (RFCOMM channel 1). Also a working control
    /// channel for the Bass BC1 — the one the official app uses — kept as a
    /// fallback for when its BLE peripheral is not advertising.
    pub const SERIAL_PORT: &str = "00001101-0000-1000-8000-00805f9b34fb";
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatteryState {
    pub left_pct: u8,
    pub right_pct: u8,
    pub left_charging: bool,
    pub right_charging: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AncMode {
    // BP1 Pro ANC — verified on hardware.
    Off,
    Anc,
    Transparency,
}

impl AncMode {
    /// ANC modes supported by a given model (for UI filtering).
    pub fn supported_by(model: BaseusModel) -> &'static [AncMode] {
        match model {
            BaseusModel::Bp1ProAnc | BaseusModel::Bp1Ultra => {
                &[AncMode::Off, AncMode::Anc, AncMode::Transparency]
            }
            // Open-ear clip-ons: no noise control at all.
            BaseusModel::BassBc1 | BaseusModel::BowieMc1 => &[],
        }
    }
}

/// One EQ preset a model offers: the wire ID the device reports/accepts and
/// the label the official app shows for it. Preset IDs are model-specific
/// bytes (the BP1 Ultra's Podcast is `0x10`, the BC1's presets start at `0x00`
/// and skip to `0x03`, …), so presets travel as raw IDs end to end.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EqPresetInfo {
    pub id: u8,
    pub label: &'static str,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WearState {
    pub left_in_ear: bool,
    pub right_in_ear: bool,
}

/// Events emitted from the device to the app (via Tauri `device-event`).
/// Serialised as `{ "type": "<variant>", "data": <payload> }` for TypeScript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum DeviceEvent {
    BatteryUpdate(BatteryState),
    CaseUpdate(CaseState),
    AncModeUpdate(AncMode),
    /// Discrete ANC strength reported by the device (BP1 Ultra: 1–5).
    AncLevelUpdate(u8),
    /// Game/low-latency mode — independent toggle, not a mutually-exclusive ANC state.
    GameModeUpdate(bool),
    SpatialAudioUpdate(bool),
    WindReductionUpdate(bool),
    BassBoostUpdate(BassBoost),
    FirmwareUpdate(FirmwareVersion),
    WearUpdate(WearState),
    /// Active EQ preset ID (model-specific byte, see [`EqPresetInfo`]). IDs the
    /// desktop app does not offer (e.g. `0x65` custom EQ) are reported as-is;
    /// the UI then simply shows no preset selected.
    EqPresetUpdate(u8),
    Connected,
    Disconnected,
}

/// Bass boost state. The device keeps `level` while boost is off, so turning it back
/// on restores the previous level.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BassBoost {
    pub enabled: bool,
    pub level: u8,
}

/// Firmware version of each bud, e.g. `"1.0.26"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FirmwareVersion {
    pub left: String,
    pub right: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaseState {
    pub case_pct: u8,
    pub case_charging: bool,
}

/// Registry of supported Baseus models.
///
/// Only hardware-verified models live here. The enum is intentionally kept as a
/// registry (rather than flattened to BP1-only) so future owner-contributed,
/// verified models can be added without reworking the dispatch structure.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BaseusModel {
    Bp1ProAnc,
    Bp1Ultra,
    BassBc1,
    BowieMc1,
}

impl BaseusModel {
    pub fn all() -> &'static [BaseusModel] {
        &[
            BaseusModel::Bp1ProAnc,
            BaseusModel::Bp1Ultra,
            BaseusModel::BassBc1,
            BaseusModel::BowieMc1,
        ]
    }

    pub fn display_name(self) -> &'static str {
        match self {
            BaseusModel::Bp1ProAnc => "Bass BP1 Pro ANC",
            BaseusModel::Bp1Ultra => "Bass BP1 Ultra",
            BaseusModel::BassBc1 => "Bass BC1",
            BaseusModel::BowieMc1 => "Bowie MC1",
        }
    }

    /// BLE advertising name(s) used to identify this device during scan.
    /// Includes short-form aliases for devices that omit the model suffix.
    ///
    /// Treat these as a hint, not as the primary key: the name travels in the scan
    /// response, so BlueZ reports it only intermittently and `local_name` is often
    /// `None` for a device that is plainly there. Match on `service_uuid` first.
    pub fn advertising_names(self) -> &'static [&'static str] {
        match self {
            // Firmware/region variants of the same name, reported in #7.
            BaseusModel::Bp1ProAnc => &[
                "Bass BP1 Pro",
                "Bass BP1 Pro ANC",
                "Baseus Bass BP1 Pro",
                "Baseus Bass BP1 Pro ANC",
            ],
            // Deliberately empty. The BP1 Ultra earbuds also advertise a Google Fast
            // Pair identity under the same "BP1 Ultra" name, without the control
            // service, so a name match could latch onto the wrong peripheral. The
            // Ultra is found through the shared service UUID instead and identified
            // by its wire format (see `from_wire_format`).
            BaseusModel::Bp1Ultra => &[],
            // The LE name first, then the classic (SPP) one: see `spp_name`.
            BaseusModel::BassBc1 => &["Bass BC1", "Baseus Bass BC1"],
            BaseusModel::BowieMc1 => &["Bowie MC1", "Baseus Bowie MC1"],
        }
    }

    /// Which of `advertising_names` belongs to the classic device, reached over SPP
    /// when the LE one isn't advertising.
    pub fn spp_name(self) -> Option<&'static str> {
        match self {
            BaseusModel::Bp1ProAnc | BaseusModel::Bp1Ultra => None,
            BaseusModel::BassBc1 => Some("Baseus Bass BC1"),
            BaseusModel::BowieMc1 => Some("Baseus Bowie MC1"),
        }
    }

    /// Whether the advertised name alone identifies the model. These share the BP1
    /// Pro's service and wire format, so `from_wire_format` must not override it.
    pub fn identified_by_name(self) -> bool {
        match self {
            BaseusModel::Bp1ProAnc | BaseusModel::Bp1Ultra => false,
            BaseusModel::BassBc1 | BaseusModel::BowieMc1 => true,
        }
    }

    /// GATT service UUID advertised by this model. Unlike the advertising name,
    /// this is always present in the advertisement payload, which makes it the only
    /// reliable way to spot the device on BlueZ (see `advertising_names`).
    ///
    /// The BP1 Pro and BP1 Ultra share this UUID, so it finds the device but cannot
    /// tell the two apart; [`BaseusModel::from_wire_format`] does that from the
    /// first notification.
    pub fn service_uuid(self) -> &'static str {
        match self {
            BaseusModel::Bp1ProAnc
            | BaseusModel::Bp1Ultra
            | BaseusModel::BassBc1
            | BaseusModel::BowieMc1 => ble_uuids::SERVICE,
        }
    }

    /// GATT (notify_uuid, write_uuid) for BLE control.
    /// Confirmed via nRF Connect (BP1 Pro), a WinRT GATT dump (BP1 Ultra), and
    /// a BlueZ attribute dump of the BC1's LE peripheral (same service and
    /// characteristics). SPP fallback entries ignore these.
    pub fn gatt_uuids(self) -> (&'static str, &'static str) {
        match self {
            BaseusModel::Bp1ProAnc
            | BaseusModel::Bp1Ultra
            | BaseusModel::BassBc1
            | BaseusModel::BowieMc1 => (ble_uuids::NOTIFY, ble_uuids::WRITE),
        }
    }

    /// Frame envelope this model speaks.
    pub fn wire_format(self) -> WireFormat {
        match self {
            BaseusModel::Bp1ProAnc | BaseusModel::BassBc1 | BaseusModel::BowieMc1 => {
                WireFormat::Plain
            }
            BaseusModel::Bp1Ultra => WireFormat::Crc,
        }
    }

    /// Model that speaks a given wire format. The BP1 Pro and BP1 Ultra advertise the
    /// same GATT service, so a scan cannot tell them apart, but their frames can: the
    /// Ultra wraps every notification in a `78 9C` CRC envelope (and pushes its
    /// battery report right after the notify subscription), while the Pro sends bare
    /// `AA` frames.
    pub fn from_wire_format(format: WireFormat) -> Self {
        match format {
            WireFormat::Plain => BaseusModel::Bp1ProAnc,
            WireFormat::Crc => BaseusModel::Bp1Ultra,
        }
    }

    /// Selectable ANC strength steps, or `None` when strength is a continuous byte.
    /// The BP1 Ultra exposes five discrete levels (`34 01 01`…`34 01 05`).
    pub fn anc_levels(self) -> Option<u8> {
        match self {
            BaseusModel::Bp1ProAnc | BaseusModel::BassBc1 | BaseusModel::BowieMc1 => None,
            BaseusModel::Bp1Ultra => Some(5),
        }
    }

    /// Noise-control modes that take a strength value. The BP1 Ultra's transparency
    /// has no strength, only "full" and "voice" variants.
    pub fn strength_modes(self) -> &'static [AncMode] {
        match self {
            BaseusModel::Bp1ProAnc => &[AncMode::Anc, AncMode::Transparency],
            BaseusModel::Bp1Ultra => &[AncMode::Anc],
            BaseusModel::BassBc1 | BaseusModel::BowieMc1 => &[],
        }
    }

    /// Selectable bass-boost levels, or `None` when the model has no bass boost.
    pub fn bass_boost_levels(self) -> Option<u8> {
        match self {
            BaseusModel::Bp1ProAnc => None,
            BaseusModel::Bp1Ultra => Some(3),
            // On/off only — presented as a single level.
            BaseusModel::BassBc1 | BaseusModel::BowieMc1 => Some(1),
        }
    }

    /// Whether the model has a spatial-audio toggle the app knows how to drive.
    pub fn supports_spatial_audio(self) -> bool {
        self == BaseusModel::Bp1Ultra
    }

    /// Whether the model has a wind-noise-reduction toggle the app knows how to drive.
    pub fn supports_wind_reduction(self) -> bool {
        self == BaseusModel::Bp1Ultra
    }

    /// Whether the model reports case battery at all (the `27` frame).
    /// The BC1 never sends one — in the dump, on seating a bud, or on query —
    /// so the UI hides the case card rather than showing a permanent "–".
    pub fn supports_case_battery(self) -> bool {
        match self {
            BaseusModel::Bp1ProAnc | BaseusModel::Bp1Ultra | BaseusModel::BowieMc1 => true,
            BaseusModel::BassBc1 => false,
        }
    }

    /// Whether the find-my-earbuds command is known for this model. The BP1 Ultra
    /// opcode was not captured (the official app gates the feature behind a login).
    pub fn supports_find_earbud(self) -> bool {
        match self {
            BaseusModel::Bp1ProAnc | BaseusModel::BassBc1 | BaseusModel::BowieMc1 => true,
            BaseusModel::Bp1Ultra => false,
        }
    }

    /// EQ presets this model offers in the desktop app, in display order.
    /// The BC1's official app also has a Customizable EQ (ID `0x65`); custom
    /// curves are not offered here (no slider UI yet).
    pub fn eq_presets(self) -> &'static [EqPresetInfo] {
        match self {
            BaseusModel::Bp1ProAnc => &[
                EqPresetInfo {
                    id: 0x00,
                    label: "Balanced",
                },
                EqPresetInfo {
                    id: 0x01,
                    label: "Bass Boost",
                },
                EqPresetInfo {
                    id: 0x02,
                    label: "Voice",
                },
                EqPresetInfo {
                    id: 0x03,
                    label: "Clear",
                },
            ],
            BaseusModel::Bp1Ultra => &[
                EqPresetInfo {
                    id: 0x00,
                    label: "Baseus Classic",
                },
                EqPresetInfo {
                    id: 0x01,
                    label: "Powerful Bass",
                },
                EqPresetInfo {
                    id: 0x10,
                    label: "Podcast",
                },
                EqPresetInfo {
                    id: 0x09,
                    label: "Clear Treble",
                },
            ],
            BaseusModel::BassBc1 | BaseusModel::BowieMc1 => &[
                EqPresetInfo {
                    id: 0x00,
                    label: "Baseus Classic",
                },
                EqPresetInfo {
                    id: 0x03,
                    label: "Hi-Fi Live",
                },
                EqPresetInfo {
                    id: 0x07,
                    label: "Jazz",
                },
                EqPresetInfo {
                    id: 0x09,
                    label: "Treble Boost",
                },
                EqPresetInfo {
                    id: 0x0A,
                    label: "Acoustic",
                },
                EqPresetInfo {
                    id: 0x0B,
                    label: "Rock Classic",
                },
            ],
        }
    }

    /// Look up the model from a BLE advertising name seen during a scan.
    /// Matching is case-insensitive and ignores surrounding whitespace.
    pub fn from_advertising_name(name: &str) -> Option<Self> {
        let name = name.trim();
        Self::all()
            .iter()
            .find(|m| {
                m.advertising_names()
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(name))
            })
            .copied()
    }
}

/// Product-line words that appear in the advertising names of Baseus audio gear.
/// "Bass" is matched only as a leading word ("Bass BP1 NC", "Bass EP10 Pro") so
/// that unrelated speakers with "bass" somewhere in their name don't qualify.
const BASEUS_NAME_HINTS: &[&str] = &["baseus", "bowie", "inspire", "encok", "airnora"];

/// Whether an advertised BLE name looks like a Baseus device, supported or not.
///
/// A heuristic for diagnostics only — it never decides what to connect to. It lets
/// the app tell an owner of an unsupported model "we see your earbuds, but they
/// aren't supported yet" instead of searching forever (issues #2, #5, #10).
pub fn looks_like_baseus(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.starts_with("bass ") || BASEUS_NAME_HINTS.iter().any(|hint| lower.contains(hint))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_baseus_product_names() {
        for name in [
            "Bass BP1 Pro",
            "Bass BP1 NC",
            "BASS EP10 Pro",
            "Baseus Bowie MA10",
            "Bowie M2s",
            "Baseus Inspire XH1",
            "Encok WM01",
            "  baseus AirNora 2 ",
        ] {
            assert!(looks_like_baseus(name), "{name}");
        }
    }

    #[test]
    fn ignores_unrelated_devices() {
        for name in [
            "JBL Flip 6",
            "UltraBass Speaker",
            "Bassline",
            "",
            "LE-Bose QC",
        ] {
            assert!(!looks_like_baseus(name), "{name}");
        }
    }

    #[test]
    fn bp1_pro_name_variants_resolve() {
        for name in [
            "Bass BP1 Pro",
            "BASS BP1 PRO",
            " Bass BP1 Pro ANC ",
            "Baseus Bass BP1 Pro",
            "baseus bass bp1 pro anc",
        ] {
            assert_eq!(
                BaseusModel::from_advertising_name(name),
                Some(BaseusModel::Bp1ProAnc),
                "{name:?}"
            );
        }
        assert_eq!(BaseusModel::from_advertising_name("Bass BP1 NC"), None);
    }

    #[test]
    fn bass_bc1_names_resolve() {
        for name in ["Bass BC1", "BASEUS BASS BC1", " baseus bass bc1 "] {
            assert_eq!(
                BaseusModel::from_advertising_name(name),
                Some(BaseusModel::BassBc1),
                "{name:?}"
            );
        }
        // The Lite is a different product with its own (uncaptured) protocol.
        assert_eq!(
            BaseusModel::from_advertising_name("Baseus Bass BC1 Lite"),
            None
        );
        assert!(AncMode::supported_by(BaseusModel::BassBc1).is_empty());
    }

    #[test]
    fn bowie_mc1_names_resolve() {
        for name in ["Bowie MC1", "Baseus Bowie MC1"] {
            assert_eq!(
                BaseusModel::from_advertising_name(name),
                Some(BaseusModel::BowieMc1)
            );
        }
        for model in BaseusModel::all() {
            if let Some(name) = model.spp_name() {
                assert!(model.advertising_names().contains(&name));
            }
        }
    }

    #[test]
    fn supported_models_match_the_heuristic() {
        for model in BaseusModel::all() {
            for name in model.advertising_names() {
                assert!(looks_like_baseus(name), "{name}");
            }
        }
    }
}
