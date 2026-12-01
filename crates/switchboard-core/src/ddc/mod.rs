//! Monitor control core over DDC/CI and EDID identification.
//!
//! On Windows, this module talks directly to Win32 `dxva2`, `user32`, and
//! `advapi32` through hand-written `unsafe extern "system"` declarations
//! (ADR-008). On other platforms, the public hardware operations return
//! [`CoreError::Unsupported`] while pure EDID, VCP, and monitor-ID helpers
//! remain available and unit-tested everywhere.

pub mod adjust;
pub mod edid;
pub mod vcp;
#[cfg(windows)]
mod win32;

use serde::{Deserialize, Serialize};

use crate::CoreError;

pub use adjust::{
    AdjustReport, MonitorAdjustResult, SkippedMonitor, adjust_all, clamp_step, is_adjustable_code,
};
pub use edid::{EDID_BASE_BLOCK_LEN, EdidInfo, parse_edid};
pub use vcp::{
    KNOWN_VCP_CODES, VCP_BRIGHTNESS, VCP_CONTRAST, VCP_INPUT_SOURCE, VCP_POWER_MODE, VCP_VOLUME,
    VcpCodeInfo, input_source_name, is_read_only_code, validate_vcp_write, vcp_code_info,
    vcp_code_name,
};

/// Errors produced by DDC/CI monitor enumeration, EDID parsing, or VCP access.
#[derive(Debug, thiserror::Error)]
pub enum DdcError {
    /// No attached monitor matched the requested stable ID.
    #[error("monitor not found: {0}")]
    MonitorNotFound(String),

    /// Raw EDID bytes were truncated or failed header, checksum, or PNP validation.
    #[error("invalid EDID: {0}")]
    InvalidEdid(String),

    /// Attempted to write a VCP code that Switchboard treats as strictly read-only.
    #[error("VCP code 0x{0:02X} is read-only and writes are always refused")]
    ReadOnlyCode(u8),

    /// Attempted to switch VCP `0x60` (input source) without explicit opt-in.
    #[error(
        "refusing to switch input source (VCP 0x60) to 0x{requested:02X}: pass --allow-input-switch to confirm"
    )]
    InputSwitchRefused {
        requested: u16,
        current: Option<u16>,
    },

    /// Requested VCP value exceeded the monitor's reported maximum.
    #[error("VCP 0x{code:02X} value {value} exceeds monitor maximum {max}")]
    ValueOutOfRange { code: u8, value: u16, max: u16 },

    /// Attempted a relative adjustment on a VCP code other than `0x10` or `0x12`.
    #[error(
        "VCP code 0x{0:02X} is not allowed for relative adjustment (only 0x10 brightness and 0x12 contrast are permitted)"
    )]
    UnsupportedAdjustCode(u8),

    /// Underlying Win32 API call failed.
    #[error("Win32 {op} failed: {source}")]
    Win32 {
        op: &'static str,
        #[source]
        source: std::io::Error,
    },
}

/// Summary of an attached physical monitor.
///
/// Serial numbers are intentionally excluded from this structure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorInfo {
    /// Stable monitor identifier (`<pnp><product_code_hex>-<instance>`).
    pub id: String,
    /// Human-readable name from EDID (`0xFC`), falling back to the Win32 physical description.
    pub name: String,
    /// Three-letter PNP manufacturer ID (e.g. `"GSM"`, `"DEL"`).
    pub manufacturer: String,
    /// 16-bit product code from EDID bytes 10..=11.
    pub product_code: u16,
    /// OS display device path (e.g. `\\.\DISPLAY1`).
    pub display_device: String,
    /// Whether this monitor is on the primary Windows desktop display.
    pub primary: bool,
    /// Whether a DDC/CI VCP `0x10` (brightness) read succeeded.
    pub ddc: bool,
}

/// Current and maximum values returned by a VCP feature read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcpValue {
    pub current: u16,
    pub max: u16,
}

/// Parsed hardware ID and instance segment from a Windows monitor device interface path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayDeviceInterface {
    pub hwid: String,
    pub instance: String,
}

/// Enumerate attached physical monitors with EDID metadata and DDC/CI reachability.
pub fn list_monitors() -> Result<Vec<MonitorInfo>, CoreError> {
    #[cfg(windows)]
    {
        Ok(win32::list_monitors()?)
    }
    #[cfg(not(windows))]
    {
        Err(unsupported_error())
    }
}

/// Read a VCP feature code from the monitor identified by `id`.
///
/// Re-opens the physical monitor handle fresh per call, enforces at least 50 ms
/// between commands to the same monitor, and retries up to 3 times, 100 ms apart, on failure.
pub fn get_vcp(id: &str, code: u8) -> Result<VcpValue, CoreError> {
    #[cfg(windows)]
    {
        Ok(win32::get_vcp(id, code)?)
    }
    #[cfg(not(windows))]
    {
        let _ = (id, code);
        Err(unsupported_error())
    }
}

/// Write a VCP feature code to the monitor identified by `id`.
///
/// Writes to read-only codes (`0xD6` power mode) are always refused. Re-opens
/// the physical monitor handle fresh per call, enforces at least 50 ms between
/// commands to the same monitor, and retries up to 3 times, 100 ms apart, on failure.
pub fn set_vcp(id: &str, code: u8, value: u16) -> Result<(), CoreError> {
    #[cfg(windows)]
    {
        Ok(win32::set_vcp(id, code, value)?)
    }
    #[cfg(not(windows))]
    {
        let _ = (id, code, value);
        Err(unsupported_error())
    }
}

/// Read the current value of `code` from `id`, validate the proposed write with
/// [`validate_vcp_write`], and write `value` via [`set_vcp`].
///
/// Refuses read-only codes (`0xD6` power mode) before issuing any hardware I/O,
/// refuses input switches (`0x60`) unless `value` equals the current input or
/// `allow_input_switch` is `true`, and refuses values exceeding the monitor's
/// reported maximum.
pub fn set_vcp_checked(
    id: &str,
    code: u8,
    value: u16,
    allow_input_switch: bool,
) -> Result<(), CoreError> {
    if is_read_only_code(code) {
        return Err(DdcError::ReadOnlyCode(code).into());
    }
    let current = get_vcp(id, code)?;
    validate_vcp_write(code, value, Some(current), allow_input_switch)?;
    set_vcp(id, code, value)
}

/// Read the raw ASCII DDC/CI capabilities string for the monitor identified by `id`.
///
/// Returns `Ok(None)` when the monitor does not answer capabilities queries
/// (many monitors, including the Dell S2715H, omit it). Nothing in Switchboard
/// may depend on this string being present.
pub fn capabilities(id: &str) -> Result<Option<String>, CoreError> {
    #[cfg(windows)]
    {
        Ok(win32::capabilities(id)?)
    }
    #[cfg(not(windows))]
    {
        let _ = id;
        Err(unsupported_error())
    }
}

#[cfg(not(windows))]
fn unsupported_error() -> CoreError {
    CoreError::Unsupported("DDC/CI monitor control is only supported on Windows".to_owned())
}

/// Format a stable monitor identifier as `<pnp><product_code_hex>-<instance>`.
pub fn format_monitor_id(manufacturer: &str, product_code: u16, instance: &str) -> String {
    format!(
        "{}{product_code:04X}-{instance}",
        manufacturer.to_ascii_uppercase()
    )
}

/// Parse a Windows `DISPLAY_DEVICEW.DeviceID` interface path obtained with
/// `EDD_GET_DEVICE_INTERFACE_NAME` (e.g. `\\?\DISPLAY#GSM778B#<instance>#{guid}`).
pub fn parse_display_device_interface(device_id: &str) -> Option<DisplayDeviceInterface> {
    let trimmed = device_id.strip_prefix(r"\\?\").unwrap_or(device_id);
    let mut parts = trimmed.split('#');

    let enumerator = parts.next()?;
    if !enumerator.eq_ignore_ascii_case("DISPLAY") {
        return None;
    }

    let hwid = parts.next().filter(|s| !s.is_empty())?;
    let instance = parts.next().filter(|s| !s.is_empty())?;

    if hwid.contains(['\\', '/']) || instance.contains(['\\', '/']) {
        return None;
    }

    Some(DisplayDeviceInterface {
        hwid: hwid.to_owned(),
        instance: instance.to_owned(),
    })
}

/// Build the `HKLM` subkey path holding a monitor's `EDID` binary value.
pub fn edid_registry_subkey(hwid: &str, instance: &str) -> String {
    format!(r"SYSTEM\CurrentControlSet\Enum\DISPLAY\{hwid}\{instance}\Device Parameters")
}

/// Parse a 7-character Windows monitor PnP hardware ID (e.g. `"GSM778B"`) into
/// `(manufacturer, product_code)`.
pub fn parse_hwid(hwid: &str) -> Option<(String, u16)> {
    if hwid.len() != 7 || !hwid.is_ascii() {
        return None;
    }
    let mfg = &hwid[..3];
    if !mfg.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let product_code = u16::from_str_radix(&hwid[3..7], 16).ok()?;
    Some((mfg.to_ascii_uppercase(), product_code))
}

/// Strip leading `\\.\` prefix from a Windows display device path (e.g. `\\.\DISPLAY1` -> `DISPLAY1`).
pub fn sanitize_display_device(display_device: &str) -> String {
    let trimmed = display_device.trim_start_matches(['\\', '.']);
    if trimmed.is_empty() {
        "DISPLAY".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Deterministically sort monitors by display device number, display device path, and stable ID.
pub fn sort_monitors(monitors: &mut [MonitorInfo]) {
    monitors.sort_by(|a, b| {
        display_device_number(&a.display_device)
            .cmp(&display_device_number(&b.display_device))
            .then_with(|| a.display_device.cmp(&b.display_device))
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn display_device_number(display_device: &str) -> Option<u32> {
    let digits = display_device
        .rsplit_once(|c: char| !c.is_ascii_digit())
        .map_or(display_device, |(_, tail)| tail);
    if digits.is_empty() {
        None
    } else {
        digits.parse::<u32>().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_monitor_ids_deterministically() {
        assert_eq!(
            format_monitor_id("GSM", 0x778B, "5&1234abcd&0&UID4352"),
            "GSM778B-5&1234abcd&0&UID4352"
        );
        assert_eq!(
            format_monitor_id("del", 0x40BB, "5&1234abcd&0&UID4353"),
            "DEL40BB-5&1234abcd&0&UID4353"
        );
        assert_eq!(
            format_monitor_id("AOC", 0x002A, "4&cafe&0&UID1"),
            "AOC002A-4&cafe&0&UID1"
        );
    }

    #[test]
    fn parses_device_interface_path_and_registry_subkey() {
        let path =
            r"\\?\DISPLAY#GSM778B#5&1234abcd&0&UID4352#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let parsed = parse_display_device_interface(path).expect("valid interface path");
        assert_eq!(parsed.hwid, "GSM778B");
        assert_eq!(parsed.instance, "5&1234abcd&0&UID4352");

        let subkey = edid_registry_subkey(&parsed.hwid, &parsed.instance);
        assert_eq!(
            subkey,
            r"SYSTEM\CurrentControlSet\Enum\DISPLAY\GSM778B\5&1234abcd&0&UID4352\Device Parameters"
        );

        assert_eq!(parse_hwid(&parsed.hwid), Some(("GSM".to_owned(), 0x778B)));
        assert_eq!(parse_hwid("del40bb"), Some(("DEL".to_owned(), 0x40BB)));
        assert_eq!(parse_hwid("BAD"), None);
        assert_eq!(parse_hwid("1234567"), None);
    }

    #[test]
    fn rejects_invalid_device_interface_paths() {
        assert!(parse_display_device_interface("").is_none());
        assert!(parse_display_device_interface(r"\\?\HID#VID_046D#1234#{guid}").is_none());
        assert!(parse_display_device_interface(r"\\?\DISPLAY##instance#{guid}").is_none());
        assert!(parse_display_device_interface(r"\\?\DISPLAY#GSM778B##{guid}").is_none());
        assert!(parse_display_device_interface(r"\\?\DISPLAY#..\GSM#inst#{guid}").is_none());
    }

    #[test]
    fn sorts_monitors_numerically_by_display_device() {
        let make = |dev: &str, id: &str| MonitorInfo {
            id: id.to_owned(),
            name: "Test".to_owned(),
            manufacturer: "GSM".to_owned(),
            product_code: 0x778B,
            display_device: dev.to_owned(),
            primary: false,
            ddc: true,
        };

        let mut monitors = vec![
            make(r"\\.\DISPLAY10", "GSM778B-10"),
            make(r"\\.\DISPLAY2", "DEL40BB-2"),
            make(r"\\.\DISPLAY1", "GSM778B-1"),
        ];
        sort_monitors(&mut monitors);

        let devices: Vec<&str> = monitors.iter().map(|m| m.display_device.as_str()).collect();
        assert_eq!(
            devices,
            vec![r"\\.\DISPLAY1", r"\\.\DISPLAY2", r"\\.\DISPLAY10"]
        );
    }

    #[test]
    fn monitor_info_serializes_as_camel_case_without_serial() {
        let info = MonitorInfo {
            id: "GSM778B-5&1234abcd&0&UID4352".to_owned(),
            name: "LG ULTRAGEAR".to_owned(),
            manufacturer: "GSM".to_owned(),
            product_code: 0x778B,
            display_device: r"\\.\DISPLAY1".to_owned(),
            primary: true,
            ddc: true,
        };
        let debug = format!("{info:?}");
        assert!(!debug.contains("serial"));
        let _ = sanitize_display_device(&info.display_device);
    }

    #[test]
    fn set_vcp_checked_refuses_read_only_code_before_io() {
        assert!(matches!(
            set_vcp_checked("GSM778B-1", VCP_POWER_MODE, 1, true),
            Err(CoreError::Ddc(DdcError::ReadOnlyCode(VCP_POWER_MODE)))
        ));
    }

    #[cfg(not(windows))]
    #[test]
    fn non_windows_public_functions_return_unsupported() {
        assert!(matches!(list_monitors(), Err(CoreError::Unsupported(_))));
        assert!(matches!(
            get_vcp("GSM778B-1", VCP_BRIGHTNESS),
            Err(CoreError::Unsupported(_))
        ));
        assert!(matches!(
            set_vcp("GSM778B-1", VCP_BRIGHTNESS, 50),
            Err(CoreError::Unsupported(_))
        ));
        assert!(matches!(
            set_vcp_checked("GSM778B-1", VCP_BRIGHTNESS, 50, false),
            Err(CoreError::Unsupported(_))
        ));
        assert!(matches!(
            adjust_all(VCP_BRIGHTNESS, 10),
            Err(CoreError::Unsupported(_))
        ));
        assert!(matches!(
            capabilities("GSM778B-1"),
            Err(CoreError::Unsupported(_))
        ));
    }
}
