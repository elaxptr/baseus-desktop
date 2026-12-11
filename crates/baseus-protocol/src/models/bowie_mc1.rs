//! Baseus Bowie MC1 (firmware 2.1.21), captured from the official app over SPP
//! (issue #12, `docs/protocol/bowie-mc1.md`).
//!
//! Same plain frames as the Bass BC1, which does the decoding and the simple
//! commands. Only the EQ filter tables differ, and the MC1 also reports its case
//! battery.

use super::bass_bc1::{op, BassBc1};
use crate::{models::DecodeError, types::DeviceEvent, Frame};

pub struct BowieMc1;

/// Filter entries every preset starts with (8 bytes each: frequency, gain, Q, type).
const EQ_HEAD: [u8; 40] = [
    0x32, 0x00, 0x78, 0x00, 0x07, 0x00, 0x04, 0x00, 0x94, 0x11, 0x32, 0x00, 0x0A, 0x00, 0x01, 0x00,
    0xE0, 0x2E, 0xF0, 0x00, 0x07, 0x00, 0x02, 0x00, 0xC0, 0x12, 0x5A, 0x00, 0x28, 0x00, 0x01, 0x00,
    0x5F, 0x00, 0xA0, 0x00, 0x07, 0x00, 0x01, 0x00,
];

const EQ_HIFI_LIVE: [u8; 16] = [
    0x64, 0x00, 0x46, 0x00, 0x07, 0x00, 0x01, 0x00, 0x7C, 0x15, 0x5A, 0x00, 0x07, 0x00, 0x01, 0x00,
];
const EQ_JAZZ: [u8; 16] = [
    0x2C, 0x01, 0xA0, 0x00, 0x0A, 0x00, 0x01, 0x00, 0xB8, 0x0B, 0x96, 0x00, 0x04, 0x00, 0x01, 0x00,
];
const EQ_TREBLE_BOOST: [u8; 8] = [0xB8, 0x0B, 0xA0, 0x00, 0x07, 0x00, 0x02, 0x00];
const EQ_ACOUSTIC: [u8; 16] = [
    0x64, 0x00, 0x5A, 0x00, 0x07, 0x00, 0x00, 0x00, 0xB8, 0x0B, 0x46, 0x00, 0x07, 0x00, 0x01, 0x00,
];
const EQ_ROCK_CLASSIC: [u8; 16] = [
    0x64, 0x00, 0x5A, 0x00, 0x07, 0x00, 0x00, 0x00, 0xB8, 0x0B, 0xA0, 0x00, 0x07, 0x00, 0x01, 0x00,
];

impl BowieMc1 {
    pub fn decode_frame(frame: &Frame) -> Result<DeviceEvent, DecodeError> {
        BassBc1::decode_frame(frame)
    }

    /// Encode an EQ preset change (the full frame), or `None` for an ID the app
    /// does not offer.
    pub fn encode_eq(id: u8) -> Option<Vec<u8>> {
        let tail: &[u8] = match id {
            0x00 => &[], // Baseus Classic
            0x03 => &EQ_HIFI_LIVE,
            0x07 => &EQ_JAZZ,
            0x09 => &EQ_TREBLE_BOOST,
            0x0A => &EQ_ACOUSTIC,
            0x0B => &EQ_ROCK_CLASSIC,
            _ => return None,
        };
        Some([&[0xBA, op::EQ_SET, id], &EQ_HEAD[..], tail].concat())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{BaseusModel, CaseState, FirmwareVersion};

    const CAPTURE: &str =
        include_str!("../../../../docs/protocol/captures/bowie-mc1-app-session.txt");

    fn captured(direction: &str) -> Vec<Vec<u8>> {
        CAPTURE
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| {
                let mut cols = l.split_whitespace().skip(1);
                (cols.next()? == direction).then(|| cols.next())?
            })
            .map(|hex| {
                (0..hex.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn commands_match_official_app_byte_for_byte() {
        let sent = captured(">");
        for preset in BaseusModel::BowieMc1.eq_presets() {
            let frame = BowieMc1::encode_eq(preset.id).unwrap();
            assert!(sent.contains(&frame), "{}: {frame:02x?}", preset.label);
        }
        for on in [true, false] {
            assert!(sent.contains(&BassBc1::encode_bass_boost(on)));
            assert!(sent.contains(&BassBc1::encode_low_latency(on)));
            assert!(sent.contains(&BassBc1::encode_find(0, on)));
            assert!(sent.contains(&BassBc1::encode_find(1, on)));
        }
        for query in BassBc1::initial_queries() {
            assert!(sent.contains(&query));
        }
        assert_eq!(BowieMc1::encode_eq(0x65), None);
    }

    #[test]
    fn every_captured_notification_is_decoded_or_known() {
        for raw in captured("<") {
            let frame = Frame::decode(&raw).unwrap();
            match BowieMc1::decode_frame(&frame) {
                Ok(_) => {}
                // Flat acks, gesture slots, and the unexplained 36.
                Err(DecodeError::UnknownOpcode(0x10 | 0x21 | 0x22 | 0x24 | 0x31 | 0x36 | 0x54)) => {
                }
                Err(e) => panic!("{raw:02x?}: {e}"),
            }
        }
    }

    #[test]
    fn case_and_firmware_decode() {
        let decode = |raw: &[u8]| BowieMc1::decode_frame(&Frame::decode(raw).unwrap()).unwrap();
        assert_eq!(
            decode(&[0xAA, 0x27, 0x64, 0x00]),
            DeviceEvent::CaseUpdate(CaseState {
                case_pct: 100,
                case_charging: false
            })
        );
        assert_eq!(
            decode(&[0xAA, 0x19, 0x01, 0x21, 0x15, 0x21, 0x15]),
            DeviceEvent::FirmwareUpdate(FirmwareVersion {
                left: "2.1.21".into(),
                right: "2.1.21".into()
            })
        );
    }
}
