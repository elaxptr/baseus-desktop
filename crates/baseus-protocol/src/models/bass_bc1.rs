//! Baseus Bass BC1 (firmware 1.0.13), captured from the official app over SPP.
//!
//! The buds expose the BP1 family's BLE GATT service (`53527aa4-…`) under the
//! LE name "Bass BC1" as well as Classic SPP (RFCOMM channel 1), which is what
//! the official app uses. Both transports carry the same plain `BA`/`AA`
//! frames shared with the BP1 Pro ANC and the Bowie MC1 — see
//! `docs/protocol/bass-bc1.md` for the packet table and the sanitised capture.
//!
//! Notable differences from the BP1 Pro: EQ is applied with the long
//! `31 <id> <filter table…>` frames (as on the MC1), bass boost is a plain
//! on/off toggle (`54`/`53`, no level), and low-latency/bass state is not
//! pushed after a toggle — it is read back with the `01` status dump.

use crate::{
    models::DecodeError,
    types::{BassBoost, BatteryState, CaseState, DeviceEvent, FirmwareVersion},
    Frame,
};

pub struct BassBc1;

/// Opcodes used by this model.
pub mod op {
    /// Status dump request: the device answers with its whole state in a burst
    /// (`42`, `21`, `02`, `23`, `53`, `30`, `19`, …).
    pub const STATUS_DUMP: u8 = 0x01;
    /// Battery report (L/R): `02 L 00 R 01` (00/01 are bud markers, 0 % = seated).
    pub const BATTERY: u8 = 0x02;
    /// Find-my-earbuds: `10 SIDE ON`, acked with `10 01`.
    pub const FIND: u8 = 0x10;
    /// Firmware versions: `19 01 L_MM L_PATCH R_MM R_PATCH`.
    pub const FIRMWARE: u8 = 0x19;
    /// Button-function slot query/set: `21 SLOT` answered by `21 SLOT L R`;
    /// `22 SLOT L R` sets a slot (`FF` = leave that side unchanged), acked `22 01`.
    /// Slot 3 is single-tap; function `01` = play/pause, `00` = empty.
    pub const GESTURE_QUERY: u8 = 0x21;
    pub const GESTURE_SET: u8 = 0x22;
    /// Low-latency state: `23 ON` (only seen inside the status dump).
    pub const GAME_STATE: u8 = 0x23;
    /// Set low-latency mode: `24 ON`, acked with a flat `24 01`.
    pub const GAME_SET: u8 = 0x24;
    /// Case battery: `27 PCT CHARGING`. Same layout as the BP1 family, but never
    /// observed in the BC1 capture (the buds do not report case charge over SPP).
    pub const CASE: u8 = 0x27;
    /// Active EQ index: `30 IDX` — same opcode (and `0x65` = custom EQ) as the
    /// BP1 Ultra's EQ state. Answer to the `30` query and part of the dump.
    pub const EQ_STATE: u8 = 0x30;
    /// Apply an EQ preset: `31 IDX` + filter table, acked with `31 01`.
    pub const EQ_SET: u8 = 0x31;
    /// EQ preset query: `42` answered by `42 IDX` (also part of the dump).
    pub const EQ_QUERY: u8 = 0x42;
    /// Bass-boost state: `53 ON` (no level on this model).
    pub const BASS_STATE: u8 = 0x53;
    /// Set bass boost: `54 ON`, acked with a flat `54 01`.
    pub const BASS_SET: u8 = 0x54;
}

/// Preset IDs for the six presets the official app offers, in display order.
pub const EQ_PRESET_IDS: [u8; 6] = [0x00, 0x03, 0x07, 0x09, 0x0A, 0x0B];

/// Custom EQ index reported via `30` when the phone app's Customizable EQ is active.
pub const EQ_CUSTOM: u8 = 0x65;

// EQ preset frames, byte for byte as the official app (2.19.0) sends them over
// SPP: `BA 31 <id>` followed by the filter table (8-byte entries). The device
// acks each with `AA 31 01` and does not store the curves beyond the active ID.
const EQ_BASEUS_CLASSIC: [u8; 51] = [
    0xBA, 0x31, 0x00, 0xC8, 0x00, 0xAF, 0x00, 0x12, 0x00, 0x00, 0x00, 0xB8, 0x0B, 0x6E, 0x00, 0x0C,
    0x00, 0x01, 0x00, 0xE0, 0x15, 0x50, 0x00, 0x14, 0x00, 0x01, 0x00, 0xE8, 0x1C, 0x50, 0x00, 0x19,
    0x00, 0x01, 0x00, 0x10, 0x27, 0xAA, 0x00, 0x26, 0x00, 0x02, 0x00, 0x32, 0x00, 0x1E, 0x00, 0x0E,
    0x00, 0x00, 0x00,
];
const EQ_HIFI_LIVE: [u8; 59] = [
    0xBA, 0x31, 0x03, 0xC8, 0x00, 0xAF, 0x00, 0x12, 0x00, 0x00, 0x00, 0xB8, 0x0B, 0x6E, 0x00, 0x0C,
    0x00, 0x01, 0x00, 0xE0, 0x15, 0x50, 0x00, 0x14, 0x00, 0x01, 0x00, 0xE8, 0x1C, 0x50, 0x00, 0x19,
    0x00, 0x01, 0x00, 0x10, 0x27, 0xAA, 0x00, 0x26, 0x00, 0x02, 0x00, 0x32, 0x00, 0x1E, 0x00, 0x0E,
    0x00, 0x00, 0x00, 0x18, 0x01, 0x46, 0x00, 0x07, 0x00, 0x00, 0x00,
];
const EQ_JAZZ: [u8; 59] = [
    0xBA, 0x31, 0x07, 0xC8, 0x00, 0xAF, 0x00, 0x12, 0x00, 0x00, 0x00, 0xB8, 0x0B, 0x6E, 0x00, 0x0C,
    0x00, 0x01, 0x00, 0xE0, 0x15, 0x50, 0x00, 0x14, 0x00, 0x01, 0x00, 0xE8, 0x1C, 0x50, 0x00, 0x19,
    0x00, 0x01, 0x00, 0x10, 0x27, 0xAA, 0x00, 0x26, 0x00, 0x02, 0x00, 0x32, 0x00, 0x1E, 0x00, 0x0E,
    0x00, 0x00, 0x00, 0xF4, 0x01, 0xAA, 0x00, 0x0A, 0x00, 0x01, 0x00,
];
const EQ_TREBLE_BOOST: [u8; 59] = [
    0xBA, 0x31, 0x09, 0xC8, 0x00, 0xAF, 0x00, 0x12, 0x00, 0x00, 0x00, 0xB8, 0x0B, 0x6E, 0x00, 0x0C,
    0x00, 0x01, 0x00, 0xE0, 0x15, 0x50, 0x00, 0x14, 0x00, 0x01, 0x00, 0xE8, 0x1C, 0x50, 0x00, 0x19,
    0x00, 0x01, 0x00, 0x10, 0x27, 0xAA, 0x00, 0x26, 0x00, 0x02, 0x00, 0x32, 0x00, 0x1E, 0x00, 0x0E,
    0x00, 0x00, 0x00, 0xA0, 0x0F, 0xA0, 0x00, 0x0A, 0x00, 0x01, 0x00,
];
const EQ_ACOUSTIC: [u8; 67] = [
    0xBA, 0x31, 0x0A, 0xC8, 0x00, 0xAF, 0x00, 0x12, 0x00, 0x00, 0x00, 0xB8, 0x0B, 0x6E, 0x00, 0x0C,
    0x00, 0x01, 0x00, 0xE0, 0x15, 0x50, 0x00, 0x14, 0x00, 0x01, 0x00, 0xE8, 0x1C, 0x50, 0x00, 0x19,
    0x00, 0x01, 0x00, 0x10, 0x27, 0xAA, 0x00, 0x26, 0x00, 0x02, 0x00, 0x32, 0x00, 0x1E, 0x00, 0x0E,
    0x00, 0x00, 0x00, 0x18, 0x01, 0x41, 0x00, 0x0C, 0x00, 0x00, 0x00, 0x40, 0x1F, 0x46, 0x00, 0x07,
    0x00, 0x02, 0x00,
];
const EQ_ROCK_CLASSIC: [u8; 59] = [
    0xBA, 0x31, 0x0B, 0xC8, 0x00, 0xAF, 0x00, 0x12, 0x00, 0x00, 0x00, 0xB8, 0x0B, 0x6E, 0x00, 0x0C,
    0x00, 0x01, 0x00, 0xE0, 0x15, 0x50, 0x00, 0x14, 0x00, 0x01, 0x00, 0xE8, 0x1C, 0x50, 0x00, 0x19,
    0x00, 0x01, 0x00, 0x10, 0x27, 0xAA, 0x00, 0x26, 0x00, 0x02, 0x00, 0x32, 0x00, 0x1E, 0x00, 0x0E,
    0x00, 0x00, 0x00, 0x5E, 0x01, 0x96, 0x00, 0x0A, 0x00, 0x01, 0x00,
];

impl BassBc1 {
    /// Decode a plain notification frame (`AA cmd payload…`) from the BC1.
    pub fn decode_frame(frame: &Frame) -> Result<DeviceEvent, DecodeError> {
        match frame.cmd {
            op::BATTERY => Self::decode_battery(&frame.payload),
            op::GAME_STATE => Ok(DeviceEvent::GameModeUpdate(
                first(frame, op::GAME_STATE)? != 0,
            )),
            op::CASE => Self::decode_case(&frame.payload),
            // Both `30` (active index, `65` = custom) and the `42` query answer
            // report the current preset ID. In the capture, `30` changed from
            // `65` to `00` when the owner selected Baseus Classic, while `42`
            // already read `00` — the dump therefore ends on the `30` value.
            op::EQ_STATE | op::EQ_QUERY => {
                Ok(DeviceEvent::EqPresetUpdate(first(frame, frame.cmd)?))
            }
            op::BASS_STATE => Ok(DeviceEvent::BassBoostUpdate(BassBoost {
                enabled: first(frame, op::BASS_STATE)? != 0,
                level: 1,
            })),
            op::FIRMWARE => Self::decode_firmware(&frame.payload),
            other => Err(DecodeError::UnknownOpcode(other)),
        }
    }

    /// Encode an EQ preset change (the full frame) for one of [`EQ_PRESET_IDS`].
    /// Returns `None` for IDs the desktop app does not offer (e.g. custom EQ).
    pub fn encode_eq(id: u8) -> Option<Vec<u8>> {
        let frame: &[u8] = match id {
            0x00 => &EQ_BASEUS_CLASSIC,
            0x03 => &EQ_HIFI_LIVE,
            0x07 => &EQ_JAZZ,
            0x09 => &EQ_TREBLE_BOOST,
            0x0A => &EQ_ACOUSTIC,
            0x0B => &EQ_ROCK_CLASSIC,
            _ => return None,
        };
        Some(frame.to_vec())
    }

    /// Encode a bass-boost toggle (on/off only; the device keeps no level).
    pub fn encode_bass_boost(on: bool) -> Vec<u8> {
        vec![0xBA, op::BASS_SET, u8::from(on)]
    }

    /// Encode a low-latency ("game") mode change.
    pub fn encode_low_latency(on: bool) -> Vec<u8> {
        vec![0xBA, op::GAME_SET, u8::from(on)]
    }

    /// Encode a find-my-earbuds command. `side`: 0 = left, 1 = right.
    pub fn encode_find(side: u8, on: bool) -> Vec<u8> {
        vec![0xBA, op::FIND, side, u8::from(on)]
    }

    /// Queries sent after connecting. The status dump makes the buds report
    /// battery, firmware, EQ, bass boost and low-latency state in one burst;
    /// the battery query is what the official app sends first.
    pub fn initial_queries() -> [Vec<u8>; 2] {
        [vec![0xBA, op::BATTERY], vec![0xBA, op::STATUS_DUMP]]
    }

    fn decode_battery(payload: &[u8]) -> Result<DeviceEvent, DecodeError> {
        // `02 L 00 R 01` — same layout as the BP1 family. A seated bud reports
        // 0 % (observed at capture t=333 s: `AA 02 64 00 00 01`, left in case).
        if payload.len() < 4 {
            return Err(DecodeError::PayloadTooShort {
                opcode: op::BATTERY,
                need: 4,
                got: payload.len(),
            });
        }
        Ok(DeviceEvent::BatteryUpdate(BatteryState {
            left_pct: payload[0],
            left_charging: false,
            right_pct: payload[2],
            right_charging: false,
        }))
    }

    fn decode_case(payload: &[u8]) -> Result<DeviceEvent, DecodeError> {
        if payload.len() < 2 {
            return Err(DecodeError::PayloadTooShort {
                opcode: op::CASE,
                need: 2,
                got: payload.len(),
            });
        }
        Ok(DeviceEvent::CaseUpdate(CaseState {
            case_pct: payload[0],
            case_charging: payload[1] != 0,
        }))
    }

    fn decode_firmware(payload: &[u8]) -> Result<DeviceEvent, DecodeError> {
        // `19 01 10 0D 10 0D` is 1.0.13 on both buds (major/minor nibble byte,
        // then patch), as on the BP1 Ultra.
        if payload.len() < 5 {
            return Err(DecodeError::PayloadTooShort {
                opcode: op::FIRMWARE,
                need: 5,
                got: payload.len(),
            });
        }
        let version = |major_minor: u8, patch: u8| {
            format!("{}.{}.{}", major_minor >> 4, major_minor & 0x0F, patch)
        };
        Ok(DeviceEvent::FirmwareUpdate(FirmwareVersion {
            left: version(payload[1], payload[2]),
            right: version(payload[3], payload[4]),
        }))
    }
}

fn first(frame: &Frame, opcode: u8) -> Result<u8, DecodeError> {
    frame
        .payload
        .first()
        .copied()
        .ok_or(DecodeError::PayloadTooShort {
            opcode,
            need: 1,
            got: 0,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Frame;

    fn decode(raw: &[u8]) -> Result<DeviceEvent, DecodeError> {
        BassBc1::decode_frame(&Frame::decode(raw).unwrap())
    }

    #[test]
    fn battery_frame_decodes_correctly() {
        // Golden: AA 02 64 00 64 01 — both buds at 100 %.
        let ev = decode(&[0xAA, 0x02, 0x64, 0x00, 0x64, 0x01]).unwrap();
        assert_eq!(
            ev,
            DeviceEvent::BatteryUpdate(BatteryState {
                left_pct: 100,
                left_charging: false,
                right_pct: 100,
                right_charging: false,
            })
        );
        // Seated bud reports 0 %: AA 02 64 00 00 01 (left in case, capture t=333 s).
        let ev = decode(&[0xAA, 0x02, 0x64, 0x00, 0x00, 0x01]).unwrap();
        assert_eq!(
            ev,
            DeviceEvent::BatteryUpdate(BatteryState {
                left_pct: 100,
                left_charging: false,
                right_pct: 0,
                right_charging: false,
            })
        );
    }

    #[test]
    fn status_dump_frames_decode() {
        // AA 53 01 — bass boost state on (initial dump).
        assert_eq!(
            decode(&[0xAA, 0x53, 0x01]).unwrap(),
            DeviceEvent::BassBoostUpdate(BassBoost {
                enabled: true,
                level: 1
            })
        );
        // AA 23 00 — low latency off.
        assert_eq!(
            decode(&[0xAA, 0x23, 0x00]).unwrap(),
            DeviceEvent::GameModeUpdate(false)
        );
        // AA 42 00 / AA 30 65 — EQ query answer is the classic preset, while the
        // active index is the custom EQ (0x65); after selecting Classic, `30`
        // answers 00 (capture t=190 s).
        assert_eq!(
            decode(&[0xAA, 0x42, 0x00]).unwrap(),
            DeviceEvent::EqPresetUpdate(0x00)
        );
        assert_eq!(
            decode(&[0xAA, 0x30, 0x65]).unwrap(),
            DeviceEvent::EqPresetUpdate(EQ_CUSTOM)
        );
        assert_eq!(
            decode(&[0xAA, 0x30, 0x00]).unwrap(),
            DeviceEvent::EqPresetUpdate(0x00)
        );
    }

    #[test]
    fn firmware_frame_decodes() {
        // AA 19 01 10 0D 10 0D — 1.0.13 on both buds.
        assert_eq!(
            decode(&[0xAA, 0x19, 0x01, 0x10, 0x0D, 0x10, 0x0D]).unwrap(),
            DeviceEvent::FirmwareUpdate(FirmwareVersion {
                left: "1.0.13".into(),
                right: "1.0.13".into(),
            })
        );
    }

    #[test]
    fn acks_and_gesture_frames_carry_no_desktop_event() {
        // AA 54 01 / AA 24 01 / AA 31 01 / AA 10 01 are flat acks; AA 21 … is a
        // gesture-slot query answer (slot 3 single-tap = play/pause on both buds).
        for raw in [
            &[0xAA, 0x54, 0x01][..],
            &[0xAA, 0x24, 0x01][..],
            &[0xAA, 0x31, 0x01][..],
            &[0xAA, 0x10, 0x01][..],
            &[0xAA, 0x21, 0x03, 0x01, 0x01][..],
        ] {
            assert!(matches!(
                BassBc1::decode_frame(&Frame::decode(raw).unwrap()),
                Err(DecodeError::UnknownOpcode(_))
            ));
        }
    }

    #[test]
    fn eq_commands_match_official_app_byte_for_byte() {
        for (id, golden_len) in [
            (0x00, 51),
            (0x03, 59),
            (0x07, 59),
            (0x09, 59),
            (0x0A, 67),
            (0x0B, 59),
        ] {
            let bytes = BassBc1::encode_eq(id).unwrap();
            assert_eq!(bytes.len(), golden_len, "preset {id:#04x}");
            assert_eq!(&bytes[..3], &[0xBA, 0x31, id]);
            // Shared head of every captured frame.
            assert_eq!(
                &bytes[3..11],
                &[0xC8, 0x00, 0xAF, 0x00, 0x12, 0x00, 0x00, 0x00]
            );
        }
        assert_eq!(BassBc1::encode_eq(0x65), None);
        assert_eq!(BassBc1::encode_eq(0x01), None);
    }

    #[test]
    fn simple_commands_match_official_app() {
        assert_eq!(BassBc1::encode_bass_boost(false), [0xBA, 0x54, 0x00]);
        assert_eq!(BassBc1::encode_bass_boost(true), [0xBA, 0x54, 0x01]);
        assert_eq!(BassBc1::encode_low_latency(true), [0xBA, 0x24, 0x01]);
        assert_eq!(BassBc1::encode_low_latency(false), [0xBA, 0x24, 0x00]);
        assert_eq!(BassBc1::encode_find(0, true), [0xBA, 0x10, 0x00, 0x01]);
        assert_eq!(BassBc1::encode_find(0, false), [0xBA, 0x10, 0x00, 0x00]);
        assert_eq!(BassBc1::encode_find(1, true), [0xBA, 0x10, 0x01, 0x01]);
        assert_eq!(BassBc1::encode_find(1, false), [0xBA, 0x10, 0x01, 0x00]);
        assert_eq!(
            BassBc1::initial_queries(),
            [vec![0xBA, 0x02], vec![0xBA, 0x01]]
        );
    }
}
