//! Relative multi-monitor DDC/CI adjustments for brightness (`0x10`) and contrast (`0x12`).
//!
//! Only `0x10` (brightness) and `0x12` (contrast) are permitted so callers such as
//! global hotkeys or UI quick-step buttons can never trigger input switches (`0x60`)
//! or power-mode writes (`0xD6`).

use serde::{Deserialize, Serialize};

use crate::CoreError;

use super::{
    DdcError, MonitorInfo, VCP_BRIGHTNESS, VCP_CONTRAST, VcpValue, get_vcp, list_monitors,
    set_vcp_checked,
};

/// Result of adjusting a single monitor in [`adjust_all`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorAdjustResult {
    pub id: String,
    pub name: String,
    pub before: u16,
    /// Value after the adjustment. Equals `before` when `error` is `Some(_)`.
    pub after: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Monitor skipped by [`adjust_all`] because it did not answer a DDC/CI read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedMonitor {
    pub id: String,
    pub name: String,
    pub error: String,
}

/// Aggregate report returned by [`adjust_all`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdjustReport {
    pub code: u8,
    pub delta: i32,
    pub monitors: Vec<MonitorAdjustResult>,
    pub skipped: Vec<SkippedMonitor>,
}

/// Return `true` if `code` is permitted for relative adjustment
/// (`0x10` brightness or `0x12` contrast).
pub fn is_adjustable_code(code: u8) -> bool {
    matches!(code, VCP_BRIGHTNESS | VCP_CONTRAST)
}

/// Add `delta` to `current` and clamp the result into `0..=max` without overflow.
pub fn clamp_step(current: u16, max: u16, delta: i32) -> u16 {
    let target = i64::from(current) + i64::from(delta);
    target.clamp(0, i64::from(max)) as u16
}

/// Read every attached monitor's current VCP value fresh, clamp `current + delta`
/// into `0..=max`, write it via [`set_vcp_checked`], and return per-monitor outcomes
/// plus any monitors skipped because they did not answer.
///
/// Only VCP `0x10` (brightness) and `0x12` (contrast) are allowed; any other code
/// returns [`DdcError::UnsupportedAdjustCode`].
pub fn adjust_all(code: u8, delta: i32) -> Result<AdjustReport, CoreError> {
    adjust_all_with(code, delta, list_monitors, get_vcp, |id, c, v| {
        set_vcp_checked(id, c, v, false)
    })
}

fn adjust_all_with<L, G, S>(
    code: u8,
    delta: i32,
    list_fn: L,
    mut get_fn: G,
    mut set_checked_fn: S,
) -> Result<AdjustReport, CoreError>
where
    L: FnOnce() -> Result<Vec<MonitorInfo>, CoreError>,
    G: FnMut(&str, u8) -> Result<VcpValue, CoreError>,
    S: FnMut(&str, u8, u16) -> Result<(), CoreError>,
{
    if !is_adjustable_code(code) {
        return Err(DdcError::UnsupportedAdjustCode(code).into());
    }

    let monitors = list_fn()?;
    let mut results = Vec::new();
    let mut skipped = Vec::new();

    for monitor in monitors {
        let current = match get_fn(&monitor.id, code) {
            Ok(val) => val,
            Err(err) => {
                skipped.push(SkippedMonitor {
                    id: monitor.id,
                    name: monitor.name,
                    error: err.to_string(),
                });
                continue;
            }
        };

        let target = clamp_step(current.current, current.max, delta);
        match set_checked_fn(&monitor.id, code, target) {
            Ok(()) => results.push(MonitorAdjustResult {
                id: monitor.id,
                name: monitor.name,
                before: current.current,
                after: target,
                error: None,
            }),
            Err(err) => results.push(MonitorAdjustResult {
                id: monitor.id,
                name: monitor.name,
                before: current.current,
                after: current.current,
                error: Some(err.to_string()),
            }),
        }
    }

    Ok(AdjustReport {
        code,
        delta,
        monitors: results,
        skipped,
    })
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;
    use crate::ddc::{VCP_INPUT_SOURCE, VCP_POWER_MODE, VCP_VOLUME};

    fn sample_monitor(id: &str, name: &str, ddc: bool) -> MonitorInfo {
        MonitorInfo {
            id: id.to_owned(),
            name: name.to_owned(),
            manufacturer: "GSM".to_owned(),
            product_code: 0x778B,
            display_device: r"\\.\DISPLAY1".to_owned(),
            primary: false,
            ddc,
        }
    }

    #[test]
    fn clamp_step_clamps_within_bounds_without_overflow() {
        assert_eq!(clamp_step(50, 100, 10), 60);
        assert_eq!(clamp_step(50, 100, -10), 40);
        assert_eq!(clamp_step(50, 100, 0), 50);

        assert_eq!(clamp_step(5, 100, -10), 0);
        assert_eq!(clamp_step(0, 100, -1), 0);
        assert_eq!(clamp_step(95, 100, 10), 100);
        assert_eq!(clamp_step(100, 100, 10), 100);

        assert_eq!(clamp_step(120, 100, 0), 100);
        assert_eq!(clamp_step(120, 100, -10), 100);

        assert_eq!(clamp_step(50, 100, i32::MAX), 100);
        assert_eq!(clamp_step(50, 100, i32::MIN), 0);

        assert_eq!(clamp_step(0, 0, 10), 0);
        assert_eq!(clamp_step(0, 0, -10), 0);

        assert_eq!(clamp_step(u16::MAX - 5, u16::MAX, 10), u16::MAX);
        assert_eq!(clamp_step(5, u16::MAX, -10), 0);
    }

    #[test]
    fn allows_only_brightness_and_contrast() {
        assert!(is_adjustable_code(VCP_BRIGHTNESS));
        assert!(is_adjustable_code(VCP_CONTRAST));
        assert!(!is_adjustable_code(VCP_INPUT_SOURCE));
        assert!(!is_adjustable_code(VCP_VOLUME));
        assert!(!is_adjustable_code(VCP_POWER_MODE));
        assert!(!is_adjustable_code(0x00));
        assert!(!is_adjustable_code(0xFF));
    }

    #[test]
    fn adjust_all_rejects_disallowed_vcp_codes_before_io() {
        for forbidden in [VCP_INPUT_SOURCE, VCP_VOLUME, VCP_POWER_MODE, 0xFE] {
            let err = adjust_all(forbidden, 10).unwrap_err();
            assert!(matches!(
                err,
                CoreError::Ddc(DdcError::UnsupportedAdjustCode(c)) if c == forbidden
            ));
        }
    }

    #[test]
    fn adjust_all_with_clamps_writes_and_reports_skips_and_errors() {
        let monitors = vec![
            sample_monitor("GSM778B-1", "LG ULTRAGEAR", true),
            sample_monitor("DEL40BB-2", "DELL S2715H", false),
            sample_monitor("AOC002A-3", "AOC 24G2", true),
        ];

        let mut writes: Vec<(String, u8, u16)> = Vec::new();
        let report = adjust_all_with(
            VCP_BRIGHTNESS,
            10,
            || Ok(monitors),
            |id, code| {
                assert_eq!(code, VCP_BRIGHTNESS);
                match id {
                    "GSM778B-1" => Ok(VcpValue {
                        current: 95,
                        max: 100,
                    }),
                    "DEL40BB-2" => Err(DdcError::Win32 {
                        op: "GetVCPFeatureAndVCPFeatureReply",
                        source: io::Error::other("monitor busy"),
                    }
                    .into()),
                    "AOC002A-3" => Ok(VcpValue {
                        current: 40,
                        max: 100,
                    }),
                    other => panic!("unexpected monitor id: {other}"),
                }
            },
            |id, code, val| {
                writes.push((id.to_owned(), code, val));
                if id == "AOC002A-3" {
                    return Err(DdcError::Win32 {
                        op: "SetVCPFeature",
                        source: io::Error::other("write failed"),
                    }
                    .into());
                }
                Ok(())
            },
        )
        .expect("adjust_all_with should succeed");

        assert_eq!(report.code, VCP_BRIGHTNESS);
        assert_eq!(report.delta, 10);
        assert_eq!(
            writes,
            vec![
                ("GSM778B-1".to_owned(), VCP_BRIGHTNESS, 100),
                ("AOC002A-3".to_owned(), VCP_BRIGHTNESS, 50),
            ]
        );

        assert_eq!(report.monitors.len(), 2);
        assert_eq!(
            report.monitors[0],
            MonitorAdjustResult {
                id: "GSM778B-1".to_owned(),
                name: "LG ULTRAGEAR".to_owned(),
                before: 95,
                after: 100,
                error: None,
            }
        );
        assert_eq!(report.monitors[1].id, "AOC002A-3");
        assert_eq!(report.monitors[1].before, 40);
        assert_eq!(report.monitors[1].after, 40);
        assert!(
            report.monitors[1]
                .error
                .as_deref()
                .is_some_and(|e| e.contains("write failed"))
        );

        assert_eq!(report.skipped.len(), 1);
        assert_eq!(report.skipped[0].id, "DEL40BB-2");
        assert_eq!(report.skipped[0].name, "DELL S2715H");
        assert!(report.skipped[0].error.contains("monitor busy"));
    }

    #[test]
    fn adjust_report_serializes_camel_case() {
        let report = AdjustReport {
            code: VCP_CONTRAST,
            delta: -5,
            monitors: vec![MonitorAdjustResult {
                id: "GSM778B-1".to_owned(),
                name: "LG ULTRAGEAR".to_owned(),
                before: 50,
                after: 45,
                error: None,
            }],
            skipped: vec![SkippedMonitor {
                id: "DEL40BB-2".to_owned(),
                name: "DELL S2715H".to_owned(),
                error: "busy".to_owned(),
            }],
        };

        let json = serde_json::to_string(&report).expect("serialize AdjustReport");
        assert!(json.contains("\"code\":18"));
        assert!(json.contains("\"delta\":-5"));
        assert!(!json.contains("\"error\":null"));
        assert!(json.contains("\"skipped\":[{\"id\":\"DEL40BB-2\""));
    }
}
