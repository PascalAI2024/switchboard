//! Pure binary encoders and decoders for the OpenRGB SDK wire protocol (v1..=4).
//!
//! All functions operate over byte slices with explicit bounds checks so malformed
//! or truncated payloads return [`OpenRgbError::Protocol`] without panicking.

use super::{
    ColorMode, Controller, DeviceType, Led, MAX_PROTOCOL_VERSION, MatrixMap, Mode, OpenRgbError,
    Rgb, Segment, Zone, ZoneType,
};

/// 4-byte magic prefix starting every OpenRGB SDK packet header.
pub const PACKET_MAGIC: [u8; 4] = *b"ORGB";

/// Fixed size of an OpenRGB SDK packet header in bytes.
pub const HEADER_LEN: usize = 16;

/// Upper bound on an incoming packet payload to prevent unbounded allocations.
pub const MAX_PAYLOAD_SIZE: u32 = 16 * 1024 * 1024;

/// `NET_PACKET_ID_REQUEST_CONTROLLER_COUNT`.
pub const PACKET_ID_REQUEST_CONTROLLER_COUNT: u32 = 0;

/// `NET_PACKET_ID_REQUEST_CONTROLLER_DATA`.
pub const PACKET_ID_REQUEST_CONTROLLER_DATA: u32 = 1;

/// `NET_PACKET_ID_REQUEST_PROTOCOL_VERSION`.
pub const PACKET_ID_REQUEST_PROTOCOL_VERSION: u32 = 40;

/// `NET_PACKET_ID_SET_CLIENT_NAME`.
pub const PACKET_ID_SET_CLIENT_NAME: u32 = 50;

/// `NET_PACKET_ID_DEVICE_LIST_UPDATED` (server notification).
pub const PACKET_ID_DEVICE_LIST_UPDATED: u32 = 100;

/// `NET_PACKET_ID_PROFILEMANAGER_GET_PROFILE_LIST` (protocol v2+).
pub const PACKET_ID_PROFILEMANAGER_GET_PROFILE_LIST: u32 = 150;

/// `NET_PACKET_ID_PROFILEMANAGER_LOAD_PROFILE` (protocol v2+).
pub const PACKET_ID_PROFILEMANAGER_LOAD_PROFILE: u32 = 152;

/// `NET_PACKET_ID_RGBCONTROLLER_UPDATELEDS`.
pub const PACKET_ID_RGBCONTROLLER_UPDATELEDS: u32 = 1050;

/// `NET_PACKET_ID_RGBCONTROLLER_SETCUSTOMMODE`.
pub const PACKET_ID_RGBCONTROLLER_SETCUSTOMMODE: u32 = 1100;

/// Decoded 16-byte OpenRGB SDK packet header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketHeader {
    pub device_id: u32,
    pub packet_id: u32,
    pub payload_size: u32,
}

/// Encode a 16-byte little-endian OpenRGB packet header.
pub fn encode_header(header: PacketHeader) -> [u8; HEADER_LEN] {
    let mut out = [0u8; HEADER_LEN];
    out[0..4].copy_from_slice(&PACKET_MAGIC);
    out[4..8].copy_from_slice(&header.device_id.to_le_bytes());
    out[8..12].copy_from_slice(&header.packet_id.to_le_bytes());
    out[12..16].copy_from_slice(&header.payload_size.to_le_bytes());
    out
}

/// Decode and validate a 16-byte little-endian OpenRGB packet header.
pub fn decode_header(bytes: &[u8]) -> Result<PacketHeader, OpenRgbError> {
    if bytes.len() < HEADER_LEN {
        return Err(OpenRgbError::Protocol(format!(
            "truncated packet header: expected {HEADER_LEN} bytes, got {}",
            bytes.len()
        )));
    }
    if bytes[0..4] != PACKET_MAGIC {
        return Err(OpenRgbError::Protocol(format!(
            "invalid packet magic: expected ORGB, got {:02X?}",
            &bytes[0..4]
        )));
    }

    let device_id = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let packet_id = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let payload_size = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);

    Ok(PacketHeader {
        device_id,
        packet_id,
        payload_size,
    })
}

/// Encode a complete framed packet (16-byte header followed by `payload`).
pub fn encode_packet(
    device_id: u32,
    packet_id: u32,
    payload: &[u8],
) -> Result<Vec<u8>, OpenRgbError> {
    let payload_size = u32::try_from(payload.len())
        .map_err(|_| OpenRgbError::InvalidInput("packet payload exceeds u32 length".to_owned()))?;
    let header = encode_header(PacketHeader {
        device_id,
        packet_id,
        payload_size,
    });
    let mut buf = Vec::with_capacity(HEADER_LEN + payload.len());
    buf.extend_from_slice(&header);
    buf.extend_from_slice(payload);
    Ok(buf)
}

/// Encode a single 32-bit little-endian unsigned integer payload.
pub const fn encode_u32(value: u32) -> [u8; 4] {
    value.to_le_bytes()
}

/// Decode a single 32-bit little-endian unsigned integer payload.
pub fn decode_u32(payload: &[u8]) -> Result<u32, OpenRgbError> {
    if payload.len() != 4 {
        return Err(OpenRgbError::Protocol(format!(
            "expected 4-byte u32 payload, got {} bytes",
            payload.len()
        )));
    }
    Ok(u32::from_le_bytes([
        payload[0], payload[1], payload[2], payload[3],
    ]))
}

/// Encode a null-terminated UTF-8 string payload (`strlen + 1` bytes).
///
/// Rejects strings containing interior NUL bytes.
pub fn encode_c_string(text: &str) -> Result<Vec<u8>, OpenRgbError> {
    if text.as_bytes().contains(&0) {
        return Err(OpenRgbError::InvalidInput(
            "string contains an interior NUL byte".to_owned(),
        ));
    }
    let mut buf = Vec::with_capacity(text.len() + 1);
    buf.extend_from_slice(text.as_bytes());
    buf.push(0);
    Ok(buf)
}

/// Encode a `NET_PACKET_ID_RGBCONTROLLER_UPDATELEDS` payload.
pub fn encode_update_leds(colors: &[Rgb]) -> Result<Vec<u8>, OpenRgbError> {
    let count = u16::try_from(colors.len()).map_err(|_| {
        OpenRgbError::InvalidInput(format!(
            "LED color count {} exceeds protocol u16 limit",
            colors.len()
        ))
    })?;
    let total_len = 4usize
        .checked_add(2)
        .and_then(|n| colors.len().checked_mul(4).and_then(|c| n.checked_add(c)))
        .ok_or_else(|| OpenRgbError::InvalidInput("UPDATELEDS payload size overflow".to_owned()))?;
    let data_size = u32::try_from(total_len)
        .map_err(|_| OpenRgbError::InvalidInput("UPDATELEDS payload exceeds u32".to_owned()))?;

    let mut buf = Vec::with_capacity(total_len);
    buf.extend_from_slice(&data_size.to_le_bytes());
    buf.extend_from_slice(&count.to_le_bytes());
    for rgb in colors {
        buf.extend_from_slice(&[rgb.r, rgb.g, rgb.b, 0]);
    }
    Ok(buf)
}

/// Decode a `NET_PACKET_ID_REQUEST_CONTROLLER_DATA` payload for protocol versions `1..=4`.
///
/// The controller serial number is parsed to advance the cursor and then discarded.
pub fn decode_controller_data(
    index: u32,
    protocol_version: u32,
    payload: &[u8],
) -> Result<Controller, OpenRgbError> {
    if !(1..=MAX_PROTOCOL_VERSION).contains(&protocol_version) {
        return Err(OpenRgbError::UnsupportedProtocolVersion(protocol_version));
    }

    let body = slice_sized_block(payload, "controller data")?;
    let mut cursor = Cursor::new(body);

    let device_type = DeviceType::from_wire(cursor.read_i32()?);
    let name = cursor.read_len_string()?;
    let vendor = cursor.read_len_string()?;
    let description = cursor.read_len_string()?;
    let version = cursor.read_len_string()?;
    // Parse serial to advance the cursor and validate bounds, then discard it.
    cursor.skip_len_string()?;
    let location = cursor.read_len_string()?;

    let num_modes = usize::from(cursor.read_u16()?);
    let active_mode = cursor.read_i32()?;
    let mut modes = Vec::with_capacity(num_modes.min(cursor.remaining() / 4));
    for _ in 0..num_modes {
        modes.push(decode_mode(&mut cursor, protocol_version)?);
    }

    let num_zones = usize::from(cursor.read_u16()?);
    let mut zones = Vec::with_capacity(num_zones.min(cursor.remaining() / 4));
    for _ in 0..num_zones {
        zones.push(decode_zone(&mut cursor, protocol_version)?);
    }

    let num_leds = usize::from(cursor.read_u16()?);
    let mut leds = Vec::with_capacity(num_leds.min(cursor.remaining() / 4));
    for _ in 0..num_leds {
        leds.push(decode_led(&mut cursor)?);
    }

    let num_colors = usize::from(cursor.read_u16()?);
    let mut colors = Vec::with_capacity(num_colors.min(cursor.remaining() / 4));
    for _ in 0..num_colors {
        colors.push(cursor.read_rgb()?);
    }

    Ok(Controller {
        index,
        device_type,
        name,
        vendor,
        description,
        version,
        location,
        active_mode,
        modes,
        zones,
        leds,
        colors,
    })
}

/// Decode a `NET_PACKET_ID_PROFILEMANAGER_GET_PROFILE_LIST` response payload (protocol v2+).
pub fn decode_profile_list(payload: &[u8]) -> Result<Vec<String>, OpenRgbError> {
    let body = slice_sized_block(payload, "profile list")?;
    let mut cursor = Cursor::new(body);

    let num_profiles = usize::from(cursor.read_u16()?);
    let mut profiles = Vec::with_capacity(num_profiles.min(cursor.remaining() / 2));
    for _ in 0..num_profiles {
        profiles.push(cursor.read_len_string()?);
    }
    Ok(profiles)
}

fn slice_sized_block<'a>(payload: &'a [u8], label: &str) -> Result<&'a [u8], OpenRgbError> {
    if payload.len() < 4 {
        return Err(OpenRgbError::Protocol(format!(
            "truncated {label}: missing 4-byte data_size prefix (got {} bytes)",
            payload.len()
        )));
    }
    let data_size = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
    if data_size < 4 {
        return Err(OpenRgbError::Protocol(format!(
            "invalid {label} data_size {data_size} (must be at least 4)"
        )));
    }
    if payload.len() < data_size {
        return Err(OpenRgbError::Protocol(format!(
            "truncated {label}: declared data_size {data_size}, got {} bytes",
            payload.len()
        )));
    }
    Ok(&payload[4..data_size])
}

fn decode_mode(cursor: &mut Cursor<'_>, protocol_version: u32) -> Result<Mode, OpenRgbError> {
    let name = cursor.read_len_string()?;
    let value = cursor.read_i32()?;
    let flags = cursor.read_u32()?;
    let speed_min = cursor.read_u32()?;
    let speed_max = cursor.read_u32()?;
    let (brightness_min, brightness_max) = if protocol_version >= 3 {
        (Some(cursor.read_u32()?), Some(cursor.read_u32()?))
    } else {
        (None, None)
    };
    let colors_min = cursor.read_u32()?;
    let colors_max = cursor.read_u32()?;
    let speed = cursor.read_u32()?;
    let brightness = if protocol_version >= 3 {
        Some(cursor.read_u32()?)
    } else {
        None
    };
    let direction = cursor.read_u32()?;
    let color_mode = ColorMode::from_wire(cursor.read_u32()?);

    let num_colors = usize::from(cursor.read_u16()?);
    let mut colors = Vec::with_capacity(num_colors.min(cursor.remaining() / 4));
    for _ in 0..num_colors {
        colors.push(cursor.read_rgb()?);
    }

    Ok(Mode {
        name,
        value,
        flags,
        speed_min,
        speed_max,
        brightness_min,
        brightness_max,
        colors_min,
        colors_max,
        speed,
        brightness,
        direction,
        color_mode,
        colors,
    })
}

fn decode_zone(cursor: &mut Cursor<'_>, protocol_version: u32) -> Result<Zone, OpenRgbError> {
    let name = cursor.read_len_string()?;
    let zone_type = ZoneType::from_wire(cursor.read_i32()?);
    let leds_min = cursor.read_u32()?;
    let leds_max = cursor.read_u32()?;
    let leds_count = cursor.read_u32()?;

    let matrix_len = usize::from(cursor.read_u16()?);
    let matrix = if matrix_len == 0 {
        None
    } else {
        let matrix_bytes = cursor.read_bytes(matrix_len)?;
        Some(decode_matrix_map(matrix_bytes)?)
    };

    let segments = if protocol_version >= 4 {
        let num_segments = usize::from(cursor.read_u16()?);
        let mut out = Vec::with_capacity(num_segments.min(cursor.remaining() / 4));
        for _ in 0..num_segments {
            out.push(decode_segment(cursor)?);
        }
        out
    } else {
        Vec::new()
    };

    Ok(Zone {
        name,
        zone_type,
        leds_min,
        leds_max,
        leds_count,
        matrix,
        segments,
    })
}

fn decode_matrix_map(bytes: &[u8]) -> Result<MatrixMap, OpenRgbError> {
    if bytes.len() < 8 {
        return Err(OpenRgbError::Protocol(format!(
            "truncated matrix map: expected at least 8 bytes, got {}",
            bytes.len()
        )));
    }
    let mut cursor = Cursor::new(bytes);
    let height = cursor.read_u32()?;
    let width = cursor.read_u32()?;

    let cell_count = (height as usize)
        .checked_mul(width as usize)
        .ok_or_else(|| OpenRgbError::Protocol("matrix map dimensions overflow".to_owned()))?;
    let expected_len = cell_count
        .checked_mul(4)
        .and_then(|n| n.checked_add(8))
        .ok_or_else(|| OpenRgbError::Protocol("matrix map byte length overflow".to_owned()))?;
    if expected_len != bytes.len() {
        return Err(OpenRgbError::Protocol(format!(
            "matrix map size mismatch: {height}x{width} needs {expected_len} bytes, got {}",
            bytes.len()
        )));
    }

    let mut data = Vec::with_capacity(cell_count);
    for _ in 0..cell_count {
        data.push(cursor.read_u32()?);
    }

    Ok(MatrixMap {
        height,
        width,
        data,
    })
}

fn decode_segment(cursor: &mut Cursor<'_>) -> Result<Segment, OpenRgbError> {
    let name = cursor.read_len_string()?;
    let segment_type = ZoneType::from_wire(cursor.read_i32()?);
    let start_idx = cursor.read_u32()?;
    let leds_count = cursor.read_u32()?;
    Ok(Segment {
        name,
        segment_type,
        start_idx,
        leds_count,
    })
}

fn decode_led(cursor: &mut Cursor<'_>) -> Result<Led, OpenRgbError> {
    let name = cursor.read_len_string()?;
    let value = cursor.read_u32()?;
    Ok(Led { name, value })
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    const fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], OpenRgbError> {
        let end = self.pos.checked_add(len).ok_or_else(|| {
            OpenRgbError::Protocol("cursor offset overflow while reading payload".to_owned())
        })?;
        if end > self.bytes.len() {
            return Err(OpenRgbError::Protocol(format!(
                "unexpected end of payload at offset {}: needed {len} bytes, {} remaining",
                self.pos,
                self.remaining()
            )));
        }
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u16(&mut self) -> Result<u16, OpenRgbError> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, OpenRgbError> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_i32(&mut self) -> Result<i32, OpenRgbError> {
        let b = self.read_bytes(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_rgb(&mut self) -> Result<Rgb, OpenRgbError> {
        let b = self.read_bytes(4)?;
        Ok(Rgb::new(b[0], b[1], b[2]))
    }

    fn read_len_bytes(&mut self) -> Result<&'a [u8], OpenRgbError> {
        let len = usize::from(self.read_u16()?);
        self.read_bytes(len)
    }

    fn read_len_string(&mut self) -> Result<String, OpenRgbError> {
        let raw = self.read_len_bytes()?;
        let trimmed = strip_trailing_nuls(raw);
        Ok(String::from_utf8_lossy(trimmed).into_owned())
    }

    fn skip_len_string(&mut self) -> Result<(), OpenRgbError> {
        let _ = self.read_len_bytes()?;
        Ok(())
    }
}

fn strip_trailing_nuls(mut bytes: &[u8]) -> &[u8] {
    while let Some(rest) = bytes.strip_suffix(&[0]) {
        bytes = rest;
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_len_str(buf: &mut Vec<u8>, text: &str) {
        let bytes = text.as_bytes();
        let len = u16::try_from(bytes.len() + 1).expect("test string fits in u16");
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(bytes);
        buf.push(0);
    }

    fn push_rgb(buf: &mut Vec<u8>, rgb: Rgb) {
        buf.extend_from_slice(&[rgb.r, rgb.g, rgb.b, 0]);
    }

    fn build_sample_controller_payload(protocol_version: u32, serial: &str) -> Vec<u8> {
        let mut body = Vec::new();
        // type = Keyboard (5)
        body.extend_from_slice(&5i32.to_le_bytes());
        push_len_str(&mut body, "Demo Board");
        push_len_str(&mut body, "Acme");
        push_len_str(&mut body, "USB Mechanical Keyboard");
        push_len_str(&mut body, "1.2.3");
        push_len_str(&mut body, serial);
        push_len_str(&mut body, "HID: \\\\?\\hid#vid_1234&pid_5678");

        // num_modes = 1, active_mode = 0
        body.extend_from_slice(&1u16.to_le_bytes());
        body.extend_from_slice(&0i32.to_le_bytes());

        // Mode 0
        push_len_str(&mut body, "Direct");
        body.extend_from_slice(&7i32.to_le_bytes()); // mode_value
        body.extend_from_slice(&0x19u32.to_le_bytes()); // mode_flags
        body.extend_from_slice(&1u32.to_le_bytes()); // speed_min
        body.extend_from_slice(&10u32.to_le_bytes()); // speed_max
        if protocol_version >= 3 {
            body.extend_from_slice(&0u32.to_le_bytes()); // brightness_min
            body.extend_from_slice(&100u32.to_le_bytes()); // brightness_max
        }
        body.extend_from_slice(&0u32.to_le_bytes()); // colors_min
        body.extend_from_slice(&4u32.to_le_bytes()); // colors_max
        body.extend_from_slice(&5u32.to_le_bytes()); // speed
        if protocol_version >= 3 {
            body.extend_from_slice(&80u32.to_le_bytes()); // brightness
        }
        body.extend_from_slice(&2u32.to_le_bytes()); // direction
        body.extend_from_slice(&1u32.to_le_bytes()); // color_mode = PerLed
        body.extend_from_slice(&1u16.to_le_bytes()); // mode_num_colors
        push_rgb(&mut body, Rgb::new(0x10, 0x20, 0x30));

        // num_zones = 2 (one matrix zone, one linear zone)
        body.extend_from_slice(&2u16.to_le_bytes());

        // Zone 0: Matrix 1x2
        push_len_str(&mut body, "Keys");
        body.extend_from_slice(&2i32.to_le_bytes()); // Matrix
        body.extend_from_slice(&2u32.to_le_bytes()); // leds_min
        body.extend_from_slice(&2u32.to_le_bytes()); // leds_max
        body.extend_from_slice(&2u32.to_le_bytes()); // leds_count
        // matrix_len = 8 + (1 * 2 * 4) = 16
        body.extend_from_slice(&16u16.to_le_bytes());
        body.extend_from_slice(&1u32.to_le_bytes()); // height
        body.extend_from_slice(&2u32.to_le_bytes()); // width
        body.extend_from_slice(&0u32.to_le_bytes()); // cell (0,0) -> LED 0
        body.extend_from_slice(&1u32.to_le_bytes()); // cell (0,1) -> LED 1
        if protocol_version >= 4 {
            // 1 segment on zone 0
            body.extend_from_slice(&1u16.to_le_bytes());
            push_len_str(&mut body, "Alpha");
            body.extend_from_slice(&1i32.to_le_bytes()); // Linear
            body.extend_from_slice(&0u32.to_le_bytes()); // start_idx
            body.extend_from_slice(&2u32.to_le_bytes()); // leds_count
        }

        // Zone 1: Linear, no matrix map
        push_len_str(&mut body, "Underglow");
        body.extend_from_slice(&1i32.to_le_bytes()); // Linear
        body.extend_from_slice(&1u32.to_le_bytes()); // leds_min
        body.extend_from_slice(&4u32.to_le_bytes()); // leds_max
        body.extend_from_slice(&1u32.to_le_bytes()); // leds_count
        body.extend_from_slice(&0u16.to_le_bytes()); // matrix_len = 0
        if protocol_version >= 4 {
            body.extend_from_slice(&0u16.to_le_bytes()); // num_segments = 0
        }

        // num_leds = 3
        body.extend_from_slice(&3u16.to_le_bytes());
        for (idx, led_name) in ["Key A", "Key B", "Strip 1"].iter().enumerate() {
            push_len_str(&mut body, led_name);
            body.extend_from_slice(&(idx as u32 + 100).to_le_bytes());
        }

        // num_colors = 3
        body.extend_from_slice(&3u16.to_le_bytes());
        push_rgb(&mut body, Rgb::new(0xFF, 0x00, 0x00));
        push_rgb(&mut body, Rgb::new(0x00, 0xFF, 0x00));
        push_rgb(&mut body, Rgb::new(0x00, 0x00, 0xFF));

        let data_size = u32::try_from(body.len() + 4).expect("payload fits in u32");
        let mut payload = Vec::with_capacity(body.len() + 4);
        payload.extend_from_slice(&data_size.to_le_bytes());
        payload.extend_from_slice(&body);
        payload
    }

    #[test]
    fn header_round_trips_and_rejects_bad_magic_or_short_input() {
        let hdr = PacketHeader {
            device_id: 3,
            packet_id: PACKET_ID_REQUEST_CONTROLLER_DATA,
            payload_size: 4096,
        };
        let raw = encode_header(hdr);
        assert_eq!(&raw[0..4], b"ORGB");
        assert_eq!(decode_header(&raw).unwrap(), hdr);

        let mut bad_magic = raw;
        bad_magic[0] = b'X';
        assert!(matches!(
            decode_header(&bad_magic),
            Err(OpenRgbError::Protocol(_))
        ));
        assert!(matches!(
            decode_header(&raw[..HEADER_LEN - 1]),
            Err(OpenRgbError::Protocol(_))
        ));
    }

    #[test]
    fn decodes_controller_payload_v3_and_strips_serial() {
        let sentinel = "SECRET-SERIAL-V3-987654";
        let payload = build_sample_controller_payload(3, sentinel);
        let ctrl = decode_controller_data(2, 3, &payload).unwrap();

        assert_eq!(ctrl.index, 2);
        assert_eq!(ctrl.device_type, DeviceType::Keyboard);
        assert_eq!(ctrl.name, "Demo Board");
        assert_eq!(ctrl.vendor, "Acme");
        assert_eq!(ctrl.description, "USB Mechanical Keyboard");
        assert_eq!(ctrl.version, "1.2.3");
        assert_eq!(ctrl.location, "HID: \\\\?\\hid#vid_1234&pid_5678");
        assert_eq!(ctrl.active_mode, 0);

        assert_eq!(ctrl.modes.len(), 1);
        assert_eq!(ctrl.modes[0].name, "Direct");
        assert_eq!(ctrl.modes[0].value, 7);
        assert_eq!(ctrl.modes[0].flags, 0x19);
        assert_eq!(ctrl.modes[0].brightness_min, Some(0));
        assert_eq!(ctrl.modes[0].brightness_max, Some(100));
        assert_eq!(ctrl.modes[0].brightness, Some(80));
        assert_eq!(ctrl.modes[0].color_mode, ColorMode::PerLed);
        assert_eq!(ctrl.modes[0].colors, vec![Rgb::new(0x10, 0x20, 0x30)]);

        assert_eq!(ctrl.zones.len(), 2);
        assert_eq!(ctrl.zones[0].name, "Keys");
        assert_eq!(ctrl.zones[0].zone_type, ZoneType::Matrix);
        assert_eq!(ctrl.zones[0].leds_count, 2);
        assert_eq!(
            ctrl.zones[0].matrix,
            Some(MatrixMap {
                height: 1,
                width: 2,
                data: vec![0, 1],
            })
        );
        assert!(ctrl.zones[0].segments.is_empty());
        assert_eq!(ctrl.zones[1].name, "Underglow");
        assert_eq!(ctrl.zones[1].matrix, None);

        assert_eq!(ctrl.leds.len(), 3);
        assert_eq!(ctrl.leds[0].name, "Key A");
        assert_eq!(ctrl.leds[2].name, "Strip 1");
        assert_eq!(
            ctrl.colors,
            vec![
                Rgb::new(0xFF, 0x00, 0x00),
                Rgb::new(0x00, 0xFF, 0x00),
                Rgb::new(0x00, 0x00, 0xFF),
            ]
        );

        let debug_text = format!("{ctrl:?}");
        assert!(!debug_text.contains(sentinel));
        let json_text = serde_json::to_string(&ctrl).unwrap();
        assert!(!json_text.contains(sentinel));
        assert!(!json_text.contains("serial"));
    }

    #[test]
    fn decodes_controller_payload_v4_with_segments_and_strips_serial() {
        let sentinel = "SECRET-SERIAL-V4-112233";
        let payload = build_sample_controller_payload(4, sentinel);
        let ctrl = decode_controller_data(0, 4, &payload).unwrap();

        assert_eq!(ctrl.zones.len(), 2);
        assert_eq!(
            ctrl.zones[0].segments,
            vec![Segment {
                name: "Alpha".to_owned(),
                segment_type: ZoneType::Linear,
                start_idx: 0,
                leds_count: 2,
            }]
        );
        assert!(ctrl.zones[1].segments.is_empty());

        let json_text = serde_json::to_string(&ctrl).unwrap();
        assert!(!json_text.contains(sentinel));
    }

    #[test]
    fn decodes_controller_payload_v1_without_brightness_or_segments() {
        let payload = build_sample_controller_payload(1, "SN-V1");
        let ctrl = decode_controller_data(0, 1, &payload).unwrap();
        assert_eq!(ctrl.modes[0].brightness_min, None);
        assert_eq!(ctrl.modes[0].brightness_max, None);
        assert_eq!(ctrl.modes[0].brightness, None);
        assert!(ctrl.zones[0].segments.is_empty());
    }

    #[test]
    fn truncated_controller_payloads_return_error_without_panicking() {
        for version in [1u32, 3, 4] {
            let full = build_sample_controller_payload(version, "SN-TRUNC");
            for cut in 0..full.len() {
                let err = decode_controller_data(0, version, &full[..cut]);
                assert!(
                    matches!(err, Err(OpenRgbError::Protocol(_))),
                    "expected Protocol error for v{version} cut at {cut}/{}",
                    full.len()
                );

                // Also test inner field truncation where data_size matches the truncated length.
                if cut >= 4 {
                    let mut inner = full[..cut].to_vec();
                    let declared = u32::try_from(cut).unwrap();
                    inner[0..4].copy_from_slice(&declared.to_le_bytes());
                    let inner_err = decode_controller_data(0, version, &inner);
                    assert!(
                        matches!(inner_err, Err(OpenRgbError::Protocol(_))),
                        "expected inner Protocol error for v{version} cut at {cut}/{}",
                        full.len()
                    );
                }
            }
        }
    }

    #[test]
    fn rejects_unsupported_protocol_versions() {
        let payload = build_sample_controller_payload(4, "SN");
        assert!(matches!(
            decode_controller_data(0, 0, &payload),
            Err(OpenRgbError::UnsupportedProtocolVersion(0))
        ));
        assert!(matches!(
            decode_controller_data(0, 5, &payload),
            Err(OpenRgbError::UnsupportedProtocolVersion(5))
        ));
    }

    #[test]
    fn encodes_update_leds_with_data_size_count_and_rgb0_order() {
        let colors = [Rgb::new(0x12, 0x34, 0x56), Rgb::new(0xAB, 0xCD, 0xEF)];
        let encoded = encode_update_leds(&colors).unwrap();
        assert_eq!(
            encoded,
            vec![
                14, 0, 0, 0, // data_size = 4 + 2 + 8 = 14
                2, 0, // num_colors = 2
                0x12, 0x34, 0x56, 0x00, // LED 0
                0xAB, 0xCD, 0xEF, 0x00, // LED 1
            ]
        );
    }

    #[test]
    fn decodes_profile_list_and_rejects_truncations() {
        let mut body = Vec::new();
        body.extend_from_slice(&2u16.to_le_bytes());
        push_len_str(&mut body, "Night");
        push_len_str(&mut body, "Work");
        let data_size = u32::try_from(body.len() + 4).unwrap();
        let mut payload = Vec::new();
        payload.extend_from_slice(&data_size.to_le_bytes());
        payload.extend_from_slice(&body);

        assert_eq!(
            decode_profile_list(&payload).unwrap(),
            vec!["Night".to_owned(), "Work".to_owned()]
        );

        for cut in 0..payload.len() {
            assert!(matches!(
                decode_profile_list(&payload[..cut]),
                Err(OpenRgbError::Protocol(_))
            ));
        }
    }

    #[test]
    fn parses_and_formats_rgb_hex() {
        assert_eq!(Rgb::from_hex("1a2B3c").unwrap(), Rgb::new(0x1A, 0x2B, 0x3C));
        assert_eq!(
            Rgb::from_hex("#ff0088").unwrap(),
            Rgb::new(0xFF, 0x00, 0x88)
        );
        assert_eq!(Rgb::new(0x0A, 0xBC, 0x05).to_hex(), "#0ABC05");
        assert_eq!(Rgb::new(0x0A, 0xBC, 0x05).to_hex_plain(), "0ABC05");
        assert!(Rgb::from_hex("#FFF").is_err());
        assert!(Rgb::from_hex("GGGGGG").is_err());
        assert!(Rgb::from_hex("#1234567").is_err());
    }
}
