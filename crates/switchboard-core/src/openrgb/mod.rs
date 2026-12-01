//! OpenRGB SDK TCP client bridge (ADR-003).
//!
//! Speaks the OpenRGB binary network protocol over TCP using `std::net::TcpStream`
//! with explicit connect and read/write timeouts. Negotiates up to protocol version 4
//! (OpenRGB 0.9); newer servers negotiate down to 4.
//!
//! Controller serial numbers are parsed from the wire to keep cursor offsets exact,
//! then discarded immediately and never stored, serialized, logged, or exposed.

pub mod client;
pub mod protocol;

use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use client::Client;
pub use protocol::{
    HEADER_LEN, MAX_PAYLOAD_SIZE, PACKET_ID_DEVICE_LIST_UPDATED,
    PACKET_ID_PROFILEMANAGER_GET_PROFILE_LIST, PACKET_ID_PROFILEMANAGER_LOAD_PROFILE,
    PACKET_ID_REQUEST_CONTROLLER_COUNT, PACKET_ID_REQUEST_CONTROLLER_DATA,
    PACKET_ID_REQUEST_PROTOCOL_VERSION, PACKET_ID_RGBCONTROLLER_SETCUSTOMMODE,
    PACKET_ID_RGBCONTROLLER_UPDATELEDS, PACKET_ID_SET_CLIENT_NAME, PACKET_MAGIC, PacketHeader,
};

/// Default OpenRGB SDK server host.
pub const DEFAULT_HOST: &str = "127.0.0.1";

/// Default OpenRGB SDK server TCP port ("ORGB" on a phone keypad).
pub const DEFAULT_PORT: u16 = 6742;

/// Highest OpenRGB SDK protocol version supported by this client (OpenRGB 0.9).
pub const MAX_PROTOCOL_VERSION: u32 = 4;

/// Default connect and read/write timeout for SDK calls.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(1500);

/// Client name sent to OpenRGB in `NET_PACKET_ID_SET_CLIENT_NAME`.
pub const CLIENT_NAME: &str = "Switchboard";

/// Errors produced by the OpenRGB SDK client and wire decoders.
#[derive(Debug, thiserror::Error)]
pub enum OpenRgbError {
    /// OpenRGB SDK server is not reachable (connection refused or timed out).
    #[error("OpenRGB SDK server is not running at {host}:{port}: {source}")]
    NotRunning {
        host: String,
        port: u16,
        #[source]
        source: std::io::Error,
    },

    /// Negotiated server protocol version is outside the supported range (`1..=4`).
    #[error("OpenRGB server protocol version {0} is not supported (requires 1..=4)")]
    UnsupportedProtocolVersion(u32),

    /// Requested operation requires a newer protocol version than negotiated.
    #[error(
        "OpenRGB {feature} requires protocol version {required}+ (server negotiated {negotiated})"
    )]
    UnsupportedOperation {
        feature: &'static str,
        required: u32,
        negotiated: u32,
    },

    /// Controller index is out of bounds for the connected server.
    #[error("OpenRGB controller index {index} out of range (server has {count} controllers)")]
    InvalidControllerIndex { index: u32, count: u32 },

    /// Supplied color slice length did not match the controller's LED count.
    #[error("color count mismatch: controller has {expected} LEDs, got {actual} colors")]
    ColorCountMismatch { expected: usize, actual: usize },

    /// Caller supplied an invalid argument (bad hex string, empty name, NUL byte, etc.).
    #[error("invalid OpenRGB input: {0}")]
    InvalidInput(String),

    /// Malformed, truncated, or unexpected packet received from the OpenRGB server.
    #[error("OpenRGB protocol error: {0}")]
    Protocol(String),

    /// Underlying TCP I/O error after connecting.
    #[error("OpenRGB I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// 24-bit sRGB color value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    /// Create a new RGB color.
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Parse a 6-digit hexadecimal RGB string (`"RRGGBB"` or `"#RRGGBB"`).
    pub fn from_hex(input: &str) -> Result<Self, OpenRgbError> {
        let trimmed = input.trim();
        let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
        if digits.len() != 6 || !digits.is_ascii() {
            return Err(OpenRgbError::InvalidInput(format!(
                "expected 6-digit hex color RRGGBB or #RRGGBB, got '{input}'"
            )));
        }
        let r = u8::from_str_radix(&digits[0..2], 16)
            .map_err(|_| OpenRgbError::InvalidInput(format!("invalid hex color '{input}'")))?;
        let g = u8::from_str_radix(&digits[2..4], 16)
            .map_err(|_| OpenRgbError::InvalidInput(format!("invalid hex color '{input}'")))?;
        let b = u8::from_str_radix(&digits[4..6], 16)
            .map_err(|_| OpenRgbError::InvalidInput(format!("invalid hex color '{input}'")))?;
        Ok(Self { r, g, b })
    }

    /// Format as `"#RRGGBB"` with uppercase hex digits.
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// Format as `"RRGGBB"` without a leading `#`.
    pub fn to_hex_plain(self) -> String {
        format!("{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }
}

/// OpenRGB controller hardware category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceType {
    Motherboard,
    Dram,
    Gpu,
    Cooler,
    LedStrip,
    Keyboard,
    Mouse,
    MouseMat,
    Headset,
    HeadsetStand,
    Gamepad,
    Light,
    Speaker,
    Virtual,
    Storage,
    Case,
    Microphone,
    Accessory,
    Keypad,
    Unknown(i32),
}

impl DeviceType {
    /// Decode the wire 32-bit signed integer device type.
    pub const fn from_wire(raw: i32) -> Self {
        match raw {
            0 => Self::Motherboard,
            1 => Self::Dram,
            2 => Self::Gpu,
            3 => Self::Cooler,
            4 => Self::LedStrip,
            5 => Self::Keyboard,
            6 => Self::Mouse,
            7 => Self::MouseMat,
            8 => Self::Headset,
            9 => Self::HeadsetStand,
            10 => Self::Gamepad,
            11 => Self::Light,
            12 => Self::Speaker,
            13 => Self::Virtual,
            14 => Self::Storage,
            15 => Self::Case,
            16 => Self::Microphone,
            17 => Self::Accessory,
            18 => Self::Keypad,
            other => Self::Unknown(other),
        }
    }

    /// Human-readable device category label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Motherboard => "Motherboard",
            Self::Dram => "DRAM",
            Self::Gpu => "GPU",
            Self::Cooler => "Cooler",
            Self::LedStrip => "LED Strip",
            Self::Keyboard => "Keyboard",
            Self::Mouse => "Mouse",
            Self::MouseMat => "Mouse Mat",
            Self::Headset => "Headset",
            Self::HeadsetStand => "Headset Stand",
            Self::Gamepad => "Gamepad",
            Self::Light => "Light",
            Self::Speaker => "Speaker",
            Self::Virtual => "Virtual",
            Self::Storage => "Storage",
            Self::Case => "Case",
            Self::Microphone => "Microphone",
            Self::Accessory => "Accessory",
            Self::Keypad => "Keypad",
            Self::Unknown(_) => "Unknown",
        }
    }
}

impl fmt::Display for DeviceType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// OpenRGB lighting zone geometry category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ZoneType {
    Single,
    Linear,
    Matrix,
    Unknown(i32),
}

impl ZoneType {
    /// Decode the wire 32-bit signed integer zone type.
    pub const fn from_wire(raw: i32) -> Self {
        match raw {
            0 => Self::Single,
            1 => Self::Linear,
            2 => Self::Matrix,
            other => Self::Unknown(other),
        }
    }

    /// Human-readable zone type label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Single => "Single",
            Self::Linear => "Linear",
            Self::Matrix => "Matrix",
            Self::Unknown(_) => "Unknown",
        }
    }
}

impl fmt::Display for ZoneType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// How colors are supplied to an OpenRGB controller mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorMode {
    None,
    PerLed,
    ModeSpecific,
    Random,
    Unknown(u32),
}

impl ColorMode {
    /// Decode the wire 32-bit unsigned integer color mode.
    pub const fn from_wire(raw: u32) -> Self {
        match raw {
            0 => Self::None,
            1 => Self::PerLed,
            2 => Self::ModeSpecific,
            3 => Self::Random,
            other => Self::Unknown(other),
        }
    }

    /// Human-readable color mode label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::PerLed => "Per LED",
            Self::ModeSpecific => "Mode Specific",
            Self::Random => "Random",
            Self::Unknown(_) => "Unknown",
        }
    }
}

impl fmt::Display for ColorMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// One lighting mode advertised by an OpenRGB controller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mode {
    pub name: String,
    pub value: i32,
    pub flags: u32,
    pub speed_min: u32,
    pub speed_max: u32,
    /// Minimum mode brightness (present on protocol version 3+).
    pub brightness_min: Option<u32>,
    /// Maximum mode brightness (present on protocol version 3+).
    pub brightness_max: Option<u32>,
    pub colors_min: u32,
    pub colors_max: u32,
    pub speed: u32,
    /// Current mode brightness (present on protocol version 3+).
    pub brightness: Option<u32>,
    pub direction: u32,
    pub color_mode: ColorMode,
    pub colors: Vec<Rgb>,
}

/// 2D LED matrix map attached to a matrix-type zone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatrixMap {
    pub height: u32,
    pub width: u32,
    pub data: Vec<u32>,
}

/// Named LED range within a zone (protocol version 4+).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    pub name: String,
    pub segment_type: ZoneType,
    pub start_idx: u32,
    pub leds_count: u32,
}

/// One logical LED zone on an OpenRGB controller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Zone {
    pub name: String,
    pub zone_type: ZoneType,
    pub leds_min: u32,
    pub leds_max: u32,
    pub leds_count: u32,
    pub matrix: Option<MatrixMap>,
    /// Sub-zone segments (populated on protocol version 4+).
    pub segments: Vec<Segment>,
}

/// One addressable LED descriptor on an OpenRGB controller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Led {
    pub name: String,
    pub value: u32,
}

/// Parsed state of a single OpenRGB controller.
///
/// The controller's serial string is intentionally omitted and discarded on decode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Controller {
    pub index: u32,
    pub device_type: DeviceType,
    pub name: String,
    pub vendor: String,
    pub description: String,
    pub version: String,
    pub location: String,
    pub active_mode: i32,
    pub modes: Vec<Mode>,
    pub zones: Vec<Zone>,
    pub leds: Vec<Led>,
    pub colors: Vec<Rgb>,
}
