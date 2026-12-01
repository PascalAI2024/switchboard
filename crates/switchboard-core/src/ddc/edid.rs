//! Pure, I/O-free parser for VESA EDID 1.3/1.4 128-byte base blocks.
//!
//! Serial number descriptors (tag `0xFF`) are parsed solely to detect their
//! presence (`serial_present`); the serial string itself is discarded and never
//! stored, logged, or serialized.

use super::DdcError;

/// Length of a standard EDID base block in bytes.
pub const EDID_BASE_BLOCK_LEN: usize = 128;

/// Standard 8-byte EDID base block header.
const EDID_HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];

/// Display descriptor tag for Display Product Name.
const TAG_MONITOR_NAME: u8 = 0xFC;

/// Display descriptor tag for Display Product Serial Number.
const TAG_SERIAL_NUMBER: u8 = 0xFF;

/// Parsed identity metadata from an EDID 128-byte base block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdidInfo {
    /// Three-letter PNP manufacturer ID (e.g. `"GSM"`, `"DEL"`).
    pub manufacturer: String,
    /// Little-endian 16-bit product code (bytes 10..=11).
    pub product_code: u16,
    /// Monitor product name from descriptor tag `0xFC`, if present and non-empty.
    pub name: Option<String>,
    /// Whether a non-empty serial descriptor (tag `0xFF`) was present.
    ///
    /// The serial value itself is intentionally never exposed.
    pub serial_present: bool,
}

/// Parse the 128-byte base block from raw EDID bytes.
///
/// Extension blocks beyond byte 128 (if present) are ignored.
pub fn parse_edid(raw: &[u8]) -> Result<EdidInfo, DdcError> {
    if raw.len() < EDID_BASE_BLOCK_LEN {
        return Err(DdcError::InvalidEdid(format!(
            "EDID too short: expected at least {EDID_BASE_BLOCK_LEN} bytes, got {}",
            raw.len()
        )));
    }

    let block = &raw[..EDID_BASE_BLOCK_LEN];

    if block[..8] != EDID_HEADER {
        return Err(DdcError::InvalidEdid(
            "invalid EDID magic header".to_owned(),
        ));
    }

    let checksum = block.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    if checksum != 0 {
        return Err(DdcError::InvalidEdid(format!(
            "invalid EDID base block checksum (sum mod 256 = 0x{checksum:02X})"
        )));
    }

    let manufacturer = decode_pnp_id([block[8], block[9]])?;
    let product_code = u16::from_le_bytes([block[10], block[11]]);

    let mut name: Option<String> = None;
    let mut serial_present = false;

    for idx in 0..4 {
        let start = 54 + idx * 18;
        let desc = &block[start..start + 18];

        // A display descriptor starts with pixel clock = 0 (bytes 0..=1) and reserved byte 2 = 0.
        if desc[0] != 0 || desc[1] != 0 || desc[2] != 0 {
            continue;
        }

        match desc[3] {
            TAG_MONITOR_NAME => {
                if name.is_none() {
                    name = parse_descriptor_text(&desc[5..18]);
                }
            }
            TAG_SERIAL_NUMBER => {
                // Parse the serial descriptor to verify it is non-empty, then immediately drop it.
                if let Some(_parsed_serial) = parse_descriptor_text(&desc[5..18]) {
                    serial_present = true;
                }
            }
            _ => {}
        }
    }

    Ok(EdidInfo {
        manufacturer,
        product_code,
        name,
        serial_present,
    })
}

/// Decode the 3-letter PNP manufacturer ID from EDID bytes 8..=9.
///
/// Bits 14..=10, 9..=5, and 4..=0 each encode an uppercase ASCII letter (`1 = 'A'` .. `26 = 'Z'`).
fn decode_pnp_id(bytes: [u8; 2]) -> Result<String, DdcError> {
    let raw = u16::from_be_bytes(bytes);
    let codes = [(raw >> 10) & 0x1F, (raw >> 5) & 0x1F, raw & 0x1F];

    let mut out = String::with_capacity(3);
    for code in codes {
        if !(1..=26).contains(&code) {
            return Err(DdcError::InvalidEdid(format!(
                "invalid PNP manufacturer letter code {code} in bytes 0x{:02X} 0x{:02X}",
                bytes[0], bytes[1]
            )));
        }
        let ch = (b'A' + (code as u8 - 1)) as char;
        out.push(ch);
    }
    Ok(out)
}

/// Decode a 13-byte EDID text descriptor field (`desc[5..18]`).
///
/// VESA EDID strings are terminated by `0x0A` (`\n`) when shorter than 13 bytes
/// and padded with `0x20` (` `).
fn parse_descriptor_text(bytes: &[u8]) -> Option<String> {
    let end = bytes
        .iter()
        .position(|&b| b == 0x0A || b == 0x00)
        .unwrap_or(bytes.len());
    let text = String::from_utf8_lossy(&bytes[..end]).trim().to_owned();
    if text.is_empty() { None } else { Some(text) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_pnp_id(mfg: &str) -> [u8; 2] {
        let bytes = mfg.as_bytes();
        assert_eq!(bytes.len(), 3);
        let c0 = u16::from(bytes[0] - b'A' + 1);
        let c1 = u16::from(bytes[1] - b'A' + 1);
        let c2 = u16::from(bytes[2] - b'A' + 1);
        ((c0 << 10) | (c1 << 5) | c2).to_be_bytes()
    }

    fn write_text_descriptor(block: &mut [u8; 128], slot: usize, tag: u8, text: &str) {
        let start = 54 + slot * 18;
        block[start] = 0x00;
        block[start + 1] = 0x00;
        block[start + 2] = 0x00;
        block[start + 3] = tag;
        block[start + 4] = 0x00;
        let payload = &mut block[start + 5..start + 18];
        payload.fill(0x20);
        let raw = text.as_bytes();
        let copy_len = raw.len().min(13);
        payload[..copy_len].copy_from_slice(&raw[..copy_len]);
        if copy_len < 13 {
            payload[copy_len] = 0x0A;
        }
    }

    fn finalize_checksum(block: &mut [u8; 128]) {
        let sum = block[..127].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
        block[127] = 0u8.wrapping_sub(sum);
    }

    fn build_edid(
        mfg: &str,
        product_code: u16,
        name: Option<&str>,
        serial: Option<&str>,
    ) -> [u8; 128] {
        let mut block = [0u8; 128];
        block[..8].copy_from_slice(&EDID_HEADER);
        block[8..10].copy_from_slice(&encode_pnp_id(mfg));
        block[10..12].copy_from_slice(&product_code.to_le_bytes());
        block[18] = 1; // EDID version 1
        block[19] = 4; // EDID revision 4

        // Slot 0: non-zero pixel clock (detailed timing descriptor, skipped).
        block[54] = 0x02;
        block[55] = 0x3A;

        if let Some(n) = name {
            write_text_descriptor(&mut block, 1, TAG_MONITOR_NAME, n);
        }
        if let Some(s) = serial {
            write_text_descriptor(&mut block, 2, TAG_SERIAL_NUMBER, s);
        }

        finalize_checksum(&mut block);
        block
    }

    #[test]
    fn parses_lg_ultragear_fixture_and_hides_serial() {
        let secret_serial = "401NTAB99999";
        let edid = build_edid("GSM", 0x778B, Some("LG ULTRAGEAR"), Some(secret_serial));
        assert_eq!(edid[8], 0x1E);
        assert_eq!(edid[9], 0x6D);
        assert_eq!(edid[10], 0x8B);
        assert_eq!(edid[11], 0x77);

        let parsed = parse_edid(&edid).expect("valid EDID should parse");
        assert_eq!(parsed.manufacturer, "GSM");
        assert_eq!(parsed.product_code, 0x778B);
        assert_eq!(parsed.name.as_deref(), Some("LG ULTRAGEAR"));
        assert!(parsed.serial_present);

        let debug_repr = format!("{parsed:?}");
        assert!(
            !debug_repr.contains(secret_serial),
            "serial must never appear in Debug output"
        );
    }

    #[test]
    fn parses_dell_fixture_with_extension_block() {
        let base = build_edid("DEL", 0x40BB, Some("DELL S2715H"), None);
        let mut with_ext = Vec::with_capacity(256);
        with_ext.extend_from_slice(&base);
        with_ext.extend_from_slice(&[0x02; 128]);

        let parsed = parse_edid(&with_ext).expect("256-byte EDID should parse base block");
        assert_eq!(parsed.manufacturer, "DEL");
        assert_eq!(parsed.product_code, 0x40BB);
        assert_eq!(parsed.name.as_deref(), Some("DELL S2715H"));
        assert!(!parsed.serial_present);
    }

    #[test]
    fn handles_missing_name_and_full_13_char_name() {
        let unnamed = build_edid("AOC", 0x2401, None, None);
        let parsed_unnamed = parse_edid(&unnamed).unwrap();
        assert_eq!(parsed_unnamed.name, None);
        assert!(!parsed_unnamed.serial_present);

        let full = build_edid("SAM", 0x0E12, Some("ODYSSEY-G7-32"), None);
        let parsed_full = parse_edid(&full).unwrap();
        assert_eq!(parsed_full.name.as_deref(), Some("ODYSSEY-G7-32"));
    }

    #[test]
    fn rejects_truncated_bad_header_bad_checksum_and_bad_pnp() {
        assert!(parse_edid(&[0u8; 127]).is_err());

        let mut bad_header = build_edid("GSM", 0x778B, Some("LG"), None);
        bad_header[0] = 0xAA;
        finalize_checksum(&mut bad_header);
        assert!(parse_edid(&bad_header).is_err());

        let mut bad_checksum = build_edid("GSM", 0x778B, Some("LG"), None);
        bad_checksum[127] = bad_checksum[127].wrapping_add(1);
        assert!(parse_edid(&bad_checksum).is_err());

        let mut bad_pnp = build_edid("GSM", 0x778B, Some("LG"), None);
        bad_pnp[8] = 0x00;
        bad_pnp[9] = 0x00;
        finalize_checksum(&mut bad_pnp);
        assert!(parse_edid(&bad_pnp).is_err());
    }
}
