//! VESA MCCS VCP code metadata, input source names, and write safety validation.

use super::{DdcError, VcpValue};

/// Luminance / brightness (continuous, typically `0..=100`).
pub const VCP_BRIGHTNESS: u8 = 0x10;
/// Contrast (continuous, typically `0..=100`).
pub const VCP_CONTRAST: u8 = 0x12;
/// Active video input source (non-continuous MCCS code).
pub const VCP_INPUT_SOURCE: u8 = 0x60;
/// Audio speaker volume (continuous, typically `0..=100`).
pub const VCP_VOLUME: u8 = 0x62;
/// Display power mode (read-only in Switchboard; writes are always refused).
pub const VCP_POWER_MODE: u8 = 0xD6;

/// Metadata for a well-known MCCS VCP feature code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VcpCodeInfo {
    pub code: u8,
    pub name: &'static str,
    pub read_only: bool,
}

/// Table of well-known MCCS VCP codes used by Switchboard.
pub const KNOWN_VCP_CODES: &[VcpCodeInfo] = &[
    VcpCodeInfo {
        code: VCP_BRIGHTNESS,
        name: "brightness",
        read_only: false,
    },
    VcpCodeInfo {
        code: VCP_CONTRAST,
        name: "contrast",
        read_only: false,
    },
    VcpCodeInfo {
        code: VCP_INPUT_SOURCE,
        name: "input source",
        read_only: false,
    },
    VcpCodeInfo {
        code: VCP_VOLUME,
        name: "volume",
        read_only: false,
    },
    VcpCodeInfo {
        code: VCP_POWER_MODE,
        name: "power mode",
        read_only: true,
    },
];

/// Look up metadata for a known VCP feature code.
pub fn vcp_code_info(code: u8) -> Option<VcpCodeInfo> {
    KNOWN_VCP_CODES.iter().copied().find(|c| c.code == code)
}

/// Look up the human-readable name for a known VCP feature code.
pub fn vcp_code_name(code: u8) -> Option<&'static str> {
    vcp_code_info(code).map(|c| c.name)
}

/// Return `true` if Switchboard refuses all writes to this VCP code (e.g. `0xD6` power mode).
pub fn is_read_only_code(code: u8) -> bool {
    vcp_code_info(code).is_some_and(|c| c.read_only)
}

/// Look up the standard MCCS input source label for a VCP `0x60` value.
pub fn input_source_name(value: u16) -> Option<&'static str> {
    match value {
        0x01 => Some("VGA-1"),
        0x02 => Some("VGA-2"),
        0x03 => Some("DVI-1"),
        0x04 => Some("DVI-2"),
        0x0F => Some("DP-1"),
        0x10 => Some("DP-2"),
        0x11 => Some("HDMI-1"),
        0x12 => Some("HDMI-2"),
        0x1B => Some("USB-C"),
        _ => None,
    }
}

/// Validate a proposed VCP write before sending it to hardware.
///
/// Rules:
/// - Writes to read-only codes (`0xD6` power mode) are always refused.
/// - Writes to `0x60` (input source) are refused unless `value` equals the
///   monitor's current value or `allow_input_switch` is `true`.
/// - For all other codes, when `current` is provided, `value` must be `<= current.max`.
pub fn validate_vcp_write(
    code: u8,
    value: u16,
    current: Option<VcpValue>,
    allow_input_switch: bool,
) -> Result<(), DdcError> {
    if is_read_only_code(code) {
        return Err(DdcError::ReadOnlyCode(code));
    }

    if code == VCP_INPUT_SOURCE {
        let same_as_current = current.is_some_and(|v| v.current == value);
        if !same_as_current && !allow_input_switch {
            return Err(DdcError::InputSwitchRefused {
                requested: value,
                current: current.map(|v| v.current),
            });
        }
        return Ok(());
    }

    if let Some(max) = current.map(|v| v.max).filter(|&max| value > max) {
        return Err(DdcError::ValueOutOfRange { code, value, max });
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_vcp_code_names_and_readonly_flags() {
        assert_eq!(vcp_code_name(0x10), Some("brightness"));
        assert_eq!(vcp_code_name(0x12), Some("contrast"));
        assert_eq!(vcp_code_name(0x60), Some("input source"));
        assert_eq!(vcp_code_name(0x62), Some("volume"));
        assert_eq!(vcp_code_name(0xD6), Some("power mode"));
        assert_eq!(vcp_code_name(0xFE), None);

        assert!(is_read_only_code(0xD6));
        assert!(!is_read_only_code(0x10));
        assert!(!is_read_only_code(0x12));
        assert!(!is_read_only_code(0x60));
        assert!(!is_read_only_code(0x62));
        assert!(!is_read_only_code(0xFE));
    }

    #[test]
    fn mccs_input_source_names() {
        assert_eq!(input_source_name(0x01), Some("VGA-1"));
        assert_eq!(input_source_name(0x02), Some("VGA-2"));
        assert_eq!(input_source_name(0x03), Some("DVI-1"));
        assert_eq!(input_source_name(0x04), Some("DVI-2"));
        assert_eq!(input_source_name(0x0F), Some("DP-1"));
        assert_eq!(input_source_name(0x10), Some("DP-2"));
        assert_eq!(input_source_name(0x11), Some("HDMI-1"));
        assert_eq!(input_source_name(0x12), Some("HDMI-2"));
        assert_eq!(input_source_name(0x1B), Some("USB-C"));
        assert_eq!(input_source_name(0x99), None);
    }

    #[test]
    fn validates_continuous_range_against_max() {
        let cur = Some(VcpValue {
            current: 40,
            max: 100,
        });

        assert!(validate_vcp_write(VCP_BRIGHTNESS, 0, cur, false).is_ok());
        assert!(validate_vcp_write(VCP_BRIGHTNESS, 50, cur, false).is_ok());
        assert!(validate_vcp_write(VCP_BRIGHTNESS, 100, cur, false).is_ok());

        let err = validate_vcp_write(VCP_BRIGHTNESS, 101, cur, false).unwrap_err();
        assert!(matches!(
            err,
            DdcError::ValueOutOfRange {
                code: 0x10,
                value: 101,
                max: 100,
            }
        ));
    }

    #[test]
    fn refuses_power_mode_unconditionally() {
        let cur = Some(VcpValue { current: 1, max: 5 });
        assert!(matches!(
            validate_vcp_write(VCP_POWER_MODE, 1, cur, false),
            Err(DdcError::ReadOnlyCode(0xD6))
        ));
        assert!(matches!(
            validate_vcp_write(VCP_POWER_MODE, 1, cur, true),
            Err(DdcError::ReadOnlyCode(0xD6))
        ));
        assert!(matches!(
            validate_vcp_write(VCP_POWER_MODE, 4, None, true),
            Err(DdcError::ReadOnlyCode(0xD6))
        ));
    }

    #[test]
    fn input_source_requires_same_value_or_explicit_flag() {
        let cur = Some(VcpValue {
            current: 0x0F,
            max: 0x0F,
        });

        // Writing the current input back is safe without the flag.
        assert!(validate_vcp_write(VCP_INPUT_SOURCE, 0x0F, cur, false).is_ok());

        // Switching to a different input is refused by default.
        assert!(matches!(
            validate_vcp_write(VCP_INPUT_SOURCE, 0x11, cur, false),
            Err(DdcError::InputSwitchRefused {
                requested: 0x11,
                current: Some(0x0F),
            })
        ));

        // Unknown current without flag is also refused.
        assert!(matches!(
            validate_vcp_write(VCP_INPUT_SOURCE, 0x11, None, false),
            Err(DdcError::InputSwitchRefused {
                requested: 0x11,
                current: None,
            })
        ));

        // Explicit --allow-input-switch permits switching even when value > reported max.
        assert!(validate_vcp_write(VCP_INPUT_SOURCE, 0x11, cur, true).is_ok());
    }
}
