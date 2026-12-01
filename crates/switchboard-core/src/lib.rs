//! Switchboard core library: HID enumeration, report descriptor parsing,
//! read-only interface reachability probing, and Logitech HID++ 2.0 support.

pub mod ddc;
pub mod descriptor;
pub mod hid;
pub mod hidpp;
pub mod module;
pub mod openrgb;
pub mod reach;

/// Top-level error type returned by `switchboard-core` APIs.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    /// Error from the underlying `hidapi` backend.
    #[error("HID error: {0}")]
    Hid(#[from] hidapi::HidError),

    /// Device path could not be converted to a C string (e.g., interior NUL byte).
    #[error("invalid HID device path: {0}")]
    InvalidPath(String),

    /// Requested device or interface was not found.
    #[error("device not found: {0}")]
    DeviceNotFound(String),

    /// Raw HID report descriptor was malformed or truncated.
    #[error("invalid HID report descriptor: {0}")]
    Descriptor(String),

    /// Error speaking Logitech HID++ protocol.
    #[error("HID++ error: {0}")]
    Hidpp(#[from] hidpp::HidppError),

    /// Error speaking DDC/CI or identifying monitors via EDID.
    #[error("DDC/CI error: {0}")]
    Ddc(#[from] ddc::DdcError),

    /// Operation is not supported on this platform.
    #[error("unsupported on this platform: {0}")]
    Unsupported(String),

    /// Standard I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
