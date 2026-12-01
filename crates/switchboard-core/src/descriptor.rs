//! Pure, I/O-free parser for raw USB HID report descriptors (USB HID 1.11).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::CoreError;

/// Direction / class of a HID report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReportKind {
    Input,
    Output,
    Feature,
}

/// Summary of a single `(report_id, kind)` report declared in a HID descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportSummary {
    /// Report ID (`0` when the descriptor does not declare Report IDs).
    pub report_id: u8,
    /// Input, Output, or Feature report.
    pub kind: ReportKind,
    /// Sum of `Report Size * Report Count` across all matching Main items.
    pub bits: u32,
    /// Total wire length in bytes: `ceil(bits / 8)`, plus 1 when Report IDs are in use.
    pub byte_len: usize,
    /// Usage page of the enclosing top-level collection (or current global usage page).
    pub usage_page: u16,
}

impl ReportSummary {
    /// Payload size in bytes excluding any leading Report ID byte (`ceil(bits / 8)`).
    pub fn data_bytes(&self) -> usize {
        self.bits.div_ceil(8) as usize
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct GlobalState {
    usage_page: u16,
    report_size: u32,
    report_count: u32,
    report_id: u8,
}

#[derive(Debug, Clone, Copy)]
struct ReportAccum {
    bits: u32,
    usage_page: u16,
}

/// Parse a raw HID report descriptor into merged `(report_id, kind)` report summaries.
///
/// Handles short items (0, 1, 2, and 4 byte payloads), Global state (`Usage Page`,
/// `Report Size`, `Report Count`, `Report ID`), `Push`/`Pop`, `Collection`/`End Collection`,
/// and skips Long items (`0xFE`).
pub fn parse(raw: &[u8]) -> Result<Vec<ReportSummary>, CoreError> {
    let mut state = GlobalState::default();
    let mut stack: Vec<GlobalState> = Vec::new();
    let mut collection_depth: usize = 0;
    let mut top_level_usage_page: Option<u16> = None;
    let mut uses_report_ids = false;
    let mut reports: BTreeMap<(u8, ReportKind), ReportAccum> = BTreeMap::new();

    let mut pos = 0usize;
    while pos < raw.len() {
        let prefix = raw[pos];

        // Long item (USB HID 1.11 section 6.2.2.3): 0xFE, bDataSize, bLongItemTag, data...
        if prefix == 0xFE {
            if pos + 3 > raw.len() {
                return Err(CoreError::Descriptor(format!(
                    "truncated long item header at offset {pos}"
                )));
            }
            let data_len = raw[pos + 1] as usize;
            let next_pos = pos + 3 + data_len;
            if next_pos > raw.len() {
                return Err(CoreError::Descriptor(format!(
                    "truncated long item payload at offset {pos} (need {data_len} bytes)"
                )));
            }
            pos = next_pos;
            continue;
        }

        // Short item (USB HID 1.11 section 6.2.2.2):
        // bits 0..=1: bSize (0->0, 1->1, 2->2, 3->4)
        // bits 2..=3: bType (0=Main, 1=Global, 2=Local, 3=Reserved)
        // bits 4..=7: bTag
        let data_len = match prefix & 0x03 {
            0 => 0usize,
            1 => 1,
            2 => 2,
            _ => 4,
        };
        let item_type = (prefix >> 2) & 0x03;
        let tag = (prefix >> 4) & 0x0F;

        if pos + 1 + data_len > raw.len() {
            return Err(CoreError::Descriptor(format!(
                "truncated short item at offset {pos} (expected {data_len} payload bytes)"
            )));
        }

        let value = decode_le_u32(&raw[pos + 1..pos + 1 + data_len]);
        pos += 1 + data_len;

        match item_type {
            // Main items
            0 => match tag {
                0x8 | 0x9 | 0xB => {
                    let kind = match tag {
                        0x8 => ReportKind::Input,
                        0x9 => ReportKind::Output,
                        _ => ReportKind::Feature,
                    };
                    let item_bits =
                        state
                            .report_size
                            .checked_mul(state.report_count)
                            .ok_or_else(|| {
                                CoreError::Descriptor(
                                    "report bit length overflow (size * count)".to_owned(),
                                )
                            })?;
                    let usage_page = top_level_usage_page.unwrap_or(state.usage_page);
                    let entry = reports
                        .entry((state.report_id, kind))
                        .or_insert(ReportAccum {
                            bits: 0,
                            usage_page,
                        });
                    entry.bits = entry.bits.checked_add(item_bits).ok_or_else(|| {
                        CoreError::Descriptor("cumulative report bit length overflow".to_owned())
                    })?;
                }
                0xA => {
                    if collection_depth == 0 {
                        top_level_usage_page = Some(state.usage_page);
                    }
                    collection_depth += 1;
                }
                0xC => {
                    if collection_depth == 0 {
                        return Err(CoreError::Descriptor(
                            "unmatched End Collection item".to_owned(),
                        ));
                    }
                    collection_depth -= 1;
                    if collection_depth == 0 {
                        top_level_usage_page = None;
                    }
                }
                _ => {}
            },
            // Global items
            1 => match tag {
                0x0 => state.usage_page = value as u16,
                0x7 => state.report_size = value,
                0x8 => {
                    if value > u8::MAX as u32 {
                        return Err(CoreError::Descriptor(format!(
                            "report ID {value} exceeds u8 range"
                        )));
                    }
                    state.report_id = value as u8;
                    if state.report_id != 0 {
                        uses_report_ids = true;
                    }
                }
                0x9 => state.report_count = value,
                0xA => stack.push(state),
                0xB => {
                    state = stack.pop().ok_or_else(|| {
                        CoreError::Descriptor("Pop item with empty global state stack".to_owned())
                    })?;
                }
                _ => {}
            },
            // Local (2) and Reserved (3) items do not alter global report layout.
            _ => {}
        }
    }

    let id_overhead = usize::from(uses_report_ids);
    let summaries = reports
        .into_iter()
        .map(|((report_id, kind), acc)| ReportSummary {
            report_id,
            kind,
            bits: acc.bits,
            byte_len: (acc.bits.div_ceil(8) as usize) + id_overhead,
            usage_page: acc.usage_page,
        })
        .collect();

    Ok(summaries)
}

fn decode_le_u32(bytes: &[u8]) -> u32 {
    match bytes.len() {
        0 => 0,
        1 => bytes[0] as u32,
        2 => u16::from_le_bytes([bytes[0], bytes[1]]) as u32,
        4 => u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        _ => unreachable!("HID short item payload length is always 0, 1, 2, or 4"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Standard USB HID 1.11 boot mouse (3 buttons + 5-bit padding + X + Y, no report IDs).
    const BOOT_MOUSE: &[u8] = &[
        0x05, 0x01, // Usage Page (Generic Desktop)
        0x09, 0x02, // Usage (Mouse)
        0xA1, 0x01, // Collection (Application)
        0x09, 0x01, //   Usage (Pointer)
        0xA1, 0x00, //   Collection (Physical)
        0x05, 0x09, //     Usage Page (Button)
        0x19, 0x01, //     Usage Minimum (1)
        0x29, 0x03, //     Usage Maximum (3)
        0x15, 0x00, //     Logical Minimum (0)
        0x25, 0x01, //     Logical Maximum (1)
        0x95, 0x03, //     Report Count (3)
        0x75, 0x01, //     Report Size (1)
        0x81, 0x02, //     Input (Data,Var,Abs) -> 3 bits
        0x95, 0x01, //     Report Count (1)
        0x75, 0x05, //     Report Size (5)
        0x81, 0x01, //     Input (Const) -> 5 bits
        0x05, 0x01, //     Usage Page (Generic Desktop)
        0x09, 0x30, //     Usage (X)
        0x09, 0x31, //     Usage (Y)
        0x15, 0x81, //     Logical Minimum (-127)
        0x25, 0x7F, //     Logical Maximum (127)
        0x75, 0x08, //     Report Size (8)
        0x95, 0x02, //     Report Count (2)
        0x81, 0x06, //     Input (Data,Var,Rel) -> 16 bits
        0xC0, //       End Collection
        0xC0, //     End Collection
    ];

    /// Logitech-style vendor page 0xFF00 descriptor with report ID 0x10 (6 data bytes)
    /// and report ID 0x11 (19 data bytes), both Input and Output.
    const LOGITECH_HIDPP: &[u8] = &[
        // Short HID++ collection (report ID 0x10: 6 data bytes => 7 total)
        0x06, 0x00, 0xFF, // Usage Page (0xFF00)
        0x09, 0x01, // Usage (0x01)
        0xA1, 0x01, // Collection (Application)
        0x85, 0x10, //   Report ID (0x10)
        0x75, 0x08, //   Report Size (8)
        0x95, 0x06, //   Report Count (6)
        0x15, 0x00, //   Logical Minimum (0)
        0x26, 0xFF, 0x00, // Logical Maximum (255)
        0x09, 0x01, //   Usage (0x01)
        0x81, 0x00, //   Input
        0x09, 0x01, //   Usage (0x01)
        0x91, 0x00, //   Output
        0xC0, //       End Collection
        // Long HID++ collection (report ID 0x11: 19 data bytes => 20 total)
        0x06, 0x00, 0xFF, // Usage Page (0xFF00)
        0x09, 0x02, // Usage (0x02)
        0xA1, 0x01, // Collection (Application)
        0x85, 0x11, //   Report ID (0x11)
        0x75, 0x08, //   Report Size (8)
        0x95, 0x13, //   Report Count (19)
        0x15, 0x00, //   Logical Minimum (0)
        0x26, 0xFF, 0x00, // Logical Maximum (255)
        0x09, 0x02, //   Usage (0x02)
        0x81, 0x00, //   Input
        0x09, 0x02, //   Usage (0x02)
        0x91, 0x00, //   Output
        0xC0, //       End Collection
    ];

    #[test]
    fn parses_boot_mouse_without_report_ids() {
        let reports = parse(BOOT_MOUSE).expect("boot mouse descriptor should parse");
        assert_eq!(reports.len(), 1);
        assert_eq!(
            reports[0],
            ReportSummary {
                report_id: 0,
                kind: ReportKind::Input,
                bits: 24,
                byte_len: 3,
                usage_page: 0x0001,
            }
        );
        assert_eq!(reports[0].data_bytes(), 3);
    }

    #[test]
    fn parses_logitech_hidpp_vendor_descriptor() {
        let reports = parse(LOGITECH_HIDPP).expect("HID++ descriptor should parse");
        assert_eq!(
            reports,
            vec![
                ReportSummary {
                    report_id: 0x10,
                    kind: ReportKind::Input,
                    bits: 48,
                    byte_len: 7,
                    usage_page: 0xFF00,
                },
                ReportSummary {
                    report_id: 0x10,
                    kind: ReportKind::Output,
                    bits: 48,
                    byte_len: 7,
                    usage_page: 0xFF00,
                },
                ReportSummary {
                    report_id: 0x11,
                    kind: ReportKind::Input,
                    bits: 152,
                    byte_len: 20,
                    usage_page: 0xFF00,
                },
                ReportSummary {
                    report_id: 0x11,
                    kind: ReportKind::Output,
                    bits: 152,
                    byte_len: 20,
                    usage_page: 0xFF00,
                },
            ]
        );
        assert_eq!(reports[0].data_bytes(), 6);
        assert_eq!(reports[2].data_bytes(), 19);
    }

    #[test]
    fn handles_push_pop_long_items_and_fractional_bytes() {
        let desc: &[u8] = &[
            0x06, 0x01, 0xFF, // Usage Page (0xFF01)
            0xA1, 0x01, // Collection (Application)
            0x85, 0x05, //   Report ID (5)
            0x75, 0x03, //   Report Size (3)
            0x95, 0x02, //   Report Count (2) -> 6 bits
            0xA4, //         Push global state
            0x85, 0x06, //   Report ID (6)
            0x75, 0x08, //   Report Size (8)
            0x95, 0x04, //   Report Count (4) -> 32 bits
            0xFE, 0x02, 0xAA, 0xDE, 0xAD, // Long item (2 bytes skipped)
            0xB1, 0x02, //   Feature (ID 6, 32 bits -> 4 data + 1 ID = 5 bytes)
            0xB4, //         Pop global state (restores ID 5, size 3, count 2)
            0xB1, 0x02, //   Feature (ID 5, 6 bits -> ceil(6/8)=1 data + 1 ID = 2 bytes)
            0xC0, //       End Collection
        ];

        let reports = parse(desc).expect("descriptor with push/pop and long item should parse");
        assert_eq!(
            reports,
            vec![
                ReportSummary {
                    report_id: 0x05,
                    kind: ReportKind::Feature,
                    bits: 6,
                    byte_len: 2,
                    usage_page: 0xFF01,
                },
                ReportSummary {
                    report_id: 0x06,
                    kind: ReportKind::Feature,
                    bits: 32,
                    byte_len: 5,
                    usage_page: 0xFF01,
                },
            ]
        );
    }

    #[test]
    fn rejects_truncated_and_unbalanced_descriptors() {
        // Truncated 2-byte Usage Page
        assert!(parse(&[0x06, 0x00]).is_err());
        // Truncated long item
        assert!(parse(&[0xFE, 0x04, 0x01, 0xAA]).is_err());
        // Pop with empty stack
        assert!(parse(&[0xB4]).is_err());
        // Unmatched End Collection
        assert!(parse(&[0xC0]).is_err());
    }
}
