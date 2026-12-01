//! Capture format v0 and byte-exact replay verification (P1.5).
//!
//! Capture files record hardware exchanges stripped of serial numbers and
//! platform device paths so CI and contributors can verify a declarative module
//! reproduces real device traffic byte for byte.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fmt::{self, Write as _};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::schema::{Module, ReportType, hex_u16};
use super::{Engine, IoTransport, ModuleError};
use crate::hid::HidDeviceInfo;
use crate::hidpp::RecordedStep;

/// Highest capture file `schema_version` supported by this build.
pub const SUPPORTED_CAPTURE_SCHEMA_VERSION: u32 = 0;

/// Portable, serial-free, path-free wire capture document (schema v0).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capture {
    pub schema_version: u32,
    pub device: CaptureDevice,
    pub steps: Vec<CaptureStep>,
}

/// Minimal hardware identity stored in a capture (never contains serials or paths).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureDevice {
    #[serde(with = "hex_u16")]
    pub vendor_id: u16,
    #[serde(with = "hex_u16")]
    pub product_id: u16,
    #[serde(with = "hex_u16")]
    pub usage_page: u16,
    #[serde(with = "hex_u16")]
    pub usage: u16,
}

impl From<&HidDeviceInfo> for CaptureDevice {
    fn from(info: &HidDeviceInfo) -> Self {
        Self {
            vendor_id: info.vendor_id,
            product_id: info.product_id,
            usage_page: info.usage_page,
            usage: info.usage,
        }
    }
}

/// Direction of a captured HID frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FrameDir {
    Out,
    In,
}

/// One captured HID frame encoded as space-separated hex bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureFrame {
    pub dir: FrameDir,
    pub data: String,
}

/// One labeled action and the frames exchanged during it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureStep {
    pub action: String,
    pub frames: Vec<CaptureFrame>,
}

/// Single byte-level mismatch discovered during replay verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayMismatch {
    pub step: usize,
    pub frame: usize,
    pub offset: usize,
    pub expected: Option<u8>,
    pub actual: Option<u8>,
}

impl fmt::Display for ReplayMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let exp = self
            .expected
            .map(|b| format!("0x{b:02X}"))
            .unwrap_or_else(|| "<missing>".to_owned());
        let act = self
            .actual
            .map(|b| format!("0x{b:02X}"))
            .unwrap_or_else(|| "<missing>".to_owned());
        write!(
            f,
            "step {} frame {} offset {}: expected {exp}, actual {act}",
            self.step, self.frame, self.offset
        )
    }
}

/// Result of replaying a [`Capture`] through a [`Module`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayReport {
    pub passed: bool,
    pub steps_checked: usize,
    pub steps_skipped: usize,
    pub frames_checked: usize,
    pub mismatches: Vec<ReplayMismatch>,
    pub errors: Vec<String>,
}

impl Capture {
    /// Convert recorded HID++ trace steps and device metadata into a serial-free,
    /// path-free v0 [`Capture`].
    pub fn from_hidpp_trace(device: &HidDeviceInfo, recorded: &[RecordedStep]) -> Self {
        let steps = recorded
            .iter()
            .filter(|step| !step.frames.is_empty())
            .map(|step| CaptureStep {
                action: step.action.clone(),
                frames: step
                    .frames
                    .iter()
                    .map(|frame| CaptureFrame {
                        dir: if frame.is_out {
                            FrameDir::Out
                        } else {
                            FrameDir::In
                        },
                        data: format_hex(&frame.data),
                    })
                    .collect(),
            })
            .collect();

        Self {
            schema_version: SUPPORTED_CAPTURE_SCHEMA_VERSION,
            device: CaptureDevice::from(device),
            steps,
        }
    }
}

/// Parse a capture v0 JSON string.
pub fn load_capture(json: &str) -> Result<Capture, ModuleError> {
    let capture: Capture =
        serde_json::from_str(json).map_err(|err| ModuleError::Json(err.to_string()))?;
    if capture.schema_version > SUPPORTED_CAPTURE_SCHEMA_VERSION {
        return Err(ModuleError::UnsupportedSchemaVersion {
            found: capture.schema_version,
            max_supported: SUPPORTED_CAPTURE_SCHEMA_VERSION,
        });
    }
    Ok(capture)
}

/// Load a capture v0 JSON file from disk.
pub fn load_capture_file(path: impl AsRef<Path>) -> Result<Capture, ModuleError> {
    let path = path.as_ref();
    let raw = fs::read_to_string(path).map_err(|err| {
        ModuleError::Io(format!(
            "failed to read capture '{}': {err}",
            path.display()
        ))
    })?;
    load_capture(&raw)
}

/// Format bytes as space-separated uppercase 2-digit hex (e.g. `"11 01 00 0B"`).
pub fn format_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(3));
    for (idx, b) in bytes.iter().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        let _ = write!(&mut out, "{b:02X}");
    }
    out
}

/// Parse space-separated or contiguous hex bytes into a `Vec<u8>`.
pub fn parse_hex(raw: &str) -> Result<Vec<u8>, ModuleError> {
    let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return Ok(Vec::new());
    }
    if !compact.is_ascii() {
        return Err(ModuleError::Template(format!(
            "hex byte string contains non-ASCII characters: '{raw}'"
        )));
    }
    if !compact.len().is_multiple_of(2) {
        return Err(ModuleError::Template(format!(
            "hex byte string has odd length: '{raw}'"
        )));
    }
    let mut out = Vec::with_capacity(compact.len() / 2);
    for chunk in compact.as_bytes().as_chunks::<2>().0 {
        let pair = std::str::from_utf8(chunk).map_err(|err| {
            ModuleError::Template(format!("invalid UTF-8 in hex string '{raw}': {err}"))
        })?;
        let val = u8::from_str_radix(pair, 16).map_err(|err| {
            ModuleError::Template(format!("invalid hex byte '{pair}' in '{raw}': {err}"))
        })?;
        out.push(val);
    }
    Ok(out)
}

#[derive(Debug)]
enum Action {
    Session,
    Read(String),
    Write { capability: String, value: i64 },
    Probe,
}

fn parse_action(raw: &str) -> Result<Action, String> {
    let trimmed = raw.trim();
    if trimmed == "session" {
        return Ok(Action::Session);
    }
    if trimmed == "probe" || trimmed.starts_with("probe ") {
        return Ok(Action::Probe);
    }
    if let Some(cap) = trimmed.strip_prefix("read ") {
        let cap = cap.trim();
        if cap.is_empty() {
            return Err("empty capability name in 'read' action".to_owned());
        }
        return Ok(Action::Read(cap.to_owned()));
    }
    if let Some(rest) = trimmed.strip_prefix("write ") {
        let Some((cap, val_str)) = rest.split_once('=') else {
            return Err(format!(
                "invalid write action '{trimmed}': expected 'write <cap>=<value>'"
            ));
        };
        let cap = cap.trim();
        let val_str = val_str.trim();
        if cap.is_empty() {
            return Err(format!("empty capability name in action '{trimmed}'"));
        }
        let value = parse_i64(val_str)
            .map_err(|err| format!("invalid value in action '{trimmed}': {err}"))?;
        return Ok(Action::Write {
            capability: cap.to_owned(),
            value,
        });
    }
    Err(format!(
        "unknown capture action '{trimmed}' (expected 'session', 'read <cap>', 'write <cap>=<value>', or 'probe')"
    ))
}

fn parse_i64(s: &str) -> Result<i64, String> {
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16).map_err(|e| e.to_string())
    } else {
        s.parse::<i64>().map_err(|e| e.to_string())
    }
}

struct ReplayTransport {
    in_queue: RefCell<VecDeque<Vec<u8>>>,
    out_sent: RefCell<Vec<Vec<u8>>>,
}

impl ReplayTransport {
    fn new() -> Self {
        Self {
            in_queue: RefCell::new(VecDeque::new()),
            out_sent: RefCell::new(Vec::new()),
        }
    }

    fn prepare_step(&self, in_frames: Vec<Vec<u8>>) {
        *self.in_queue.borrow_mut() = in_frames.into();
        self.out_sent.borrow_mut().clear();
    }

    fn take_out_frames(&self) -> Vec<Vec<u8>> {
        std::mem::take(&mut *self.out_sent.borrow_mut())
    }
}

impl IoTransport for ReplayTransport {
    fn send(&self, _report_type: ReportType, data: &[u8]) -> Result<(), ModuleError> {
        self.out_sent.borrow_mut().push(data.to_vec());
        Ok(())
    }

    fn receive(
        &self,
        _report_type: ReportType,
        buf: &mut [u8],
        _timeout_ms: u32,
    ) -> Result<usize, ModuleError> {
        match self.in_queue.borrow_mut().pop_front() {
            Some(pkt) => {
                let len = pkt.len().min(buf.len());
                buf[..len].copy_from_slice(&pkt[..len]);
                Ok(len)
            }
            None => Ok(0),
        }
    }
}

/// Replay `capture` against `module`: serves captured `in` frames to an [`Engine`],
/// records what the engine sends, and compares every `out` frame byte for byte.
pub fn check(module: &Module, capture: &Capture) -> ReplayReport {
    let mut mismatches = Vec::new();
    let mut errors = Vec::new();
    let mut steps_checked = 0usize;
    let mut steps_skipped = 0usize;
    let mut frames_checked = 0usize;

    if capture.schema_version > SUPPORTED_CAPTURE_SCHEMA_VERSION {
        errors.push(format!(
            "unsupported capture schema_version {} (max supported: {SUPPORTED_CAPTURE_SCHEMA_VERSION})",
            capture.schema_version
        ));
        return ReplayReport {
            passed: false,
            steps_checked,
            steps_skipped,
            frames_checked,
            mismatches,
            errors,
        };
    }

    let mut engine = Engine::new(module.clone(), ReplayTransport::new()).with_settle(false);

    for (step_idx, step) in capture.steps.iter().enumerate() {
        let action = match parse_action(&step.action) {
            Ok(act) => act,
            Err(err) => {
                errors.push(format!("step {step_idx}: {err}"));
                continue;
            }
        };

        if matches!(action, Action::Probe) {
            steps_skipped += 1;
            continue;
        }

        let mut expected_out = Vec::new();
        let mut captured_in = Vec::new();
        let mut hex_failed = false;
        for (frame_idx, frame) in step.frames.iter().enumerate() {
            match parse_hex(&frame.data) {
                Ok(bytes) => match frame.dir {
                    FrameDir::Out => expected_out.push(bytes),
                    FrameDir::In => captured_in.push(bytes),
                },
                Err(err) => {
                    errors.push(format!("step {step_idx} frame {frame_idx}: {err}"));
                    hex_failed = true;
                }
            }
        }
        if hex_failed {
            continue;
        }

        engine.transport().prepare_step(captured_in);

        let run_result = match action {
            Action::Session => engine.run_session(),
            Action::Read(ref cap) => engine.read(cap).map(|_| ()),
            Action::Write {
                ref capability,
                value,
            } => engine.write(capability, value),
            Action::Probe => unreachable!(),
        };

        let actual_out = engine.transport().take_out_frames();
        steps_checked += 1;

        diff_step_frames(step_idx, &expected_out, &actual_out, &mut mismatches);
        frames_checked += expected_out.len().max(actual_out.len());

        if let Err(err) = run_result {
            errors.push(format!("step {step_idx} ({}): {err}", step.action));
        }
    }

    if steps_checked == 0 && errors.is_empty() {
        errors.push("capture contains no replayable steps".to_owned());
    }

    let passed = mismatches.is_empty() && errors.is_empty() && steps_checked > 0;

    ReplayReport {
        passed,
        steps_checked,
        steps_skipped,
        frames_checked,
        mismatches,
        errors,
    }
}

fn diff_step_frames(
    step_idx: usize,
    expected_frames: &[Vec<u8>],
    actual_frames: &[Vec<u8>],
    mismatches: &mut Vec<ReplayMismatch>,
) {
    let frame_count = expected_frames.len().max(actual_frames.len());
    for frame_idx in 0..frame_count {
        match (expected_frames.get(frame_idx), actual_frames.get(frame_idx)) {
            (Some(exp), Some(act)) => {
                let len = exp.len().max(act.len());
                for offset in 0..len {
                    let e = exp.get(offset).copied();
                    let a = act.get(offset).copied();
                    if e != a {
                        mismatches.push(ReplayMismatch {
                            step: step_idx,
                            frame: frame_idx,
                            offset,
                            expected: e,
                            actual: a,
                        });
                    }
                }
            }
            (Some(exp), None) => {
                if exp.is_empty() {
                    mismatches.push(ReplayMismatch {
                        step: step_idx,
                        frame: frame_idx,
                        offset: 0,
                        expected: None,
                        actual: None,
                    });
                } else {
                    for (offset, &b) in exp.iter().enumerate() {
                        mismatches.push(ReplayMismatch {
                            step: step_idx,
                            frame: frame_idx,
                            offset,
                            expected: Some(b),
                            actual: None,
                        });
                    }
                }
            }
            (None, Some(act)) => {
                if act.is_empty() {
                    mismatches.push(ReplayMismatch {
                        step: step_idx,
                        frame: frame_idx,
                        offset: 0,
                        expected: None,
                        actual: None,
                    });
                } else {
                    for (offset, &b) in act.iter().enumerate() {
                        mismatches.push(ReplayMismatch {
                            step: step_idx,
                            frame: frame_idx,
                            offset,
                            expected: None,
                            actual: Some(b),
                        });
                    }
                }
            }
            (None, None) => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::module;

    const LOGITECH_MODULE_JSON: &str = r#"{
        "schema_version": 0,
        "id": "logitech-lightspeed-hidpp-mouse",
        "name": "Logitech LIGHTSPEED mouse (HID++ 2.0, via receiver)",
        "match": {
            "vendor_id": "0x046D",
            "product_id": "0xC547",
            "usage_page": "0xFF00",
            "usage": "0x0002"
        },
        "transport": {
            "send": "output",
            "receive": "input",
            "report_length": 20,
            "timeout_ms": 1000,
            "error": "11 {device_index:u8} FF"
        },
        "constants": { "device_index": 1 },
        "session": [
            {
                "id": "dpi_feature",
                "send": "11 {device_index:u8} 00 0B 22 01",
                "expect": "11 {device_index:u8} 00 0B",
                "capture": { "offset": 4, "type": "u8" }
            },
            {
                "id": "rate_feature",
                "send": "11 {device_index:u8} 00 0B 80 60",
                "expect": "11 {device_index:u8} 00 0B",
                "capture": { "offset": 4, "type": "u8" }
            }
        ],
        "capabilities": {
            "dpi": {
                "kind": "range",
                "min": 100,
                "max": 25600,
                "step": 50,
                "unit": "DPI",
                "read": {
                    "send": "11 {device_index:u8} {dpi_feature:u8} 2B 00",
                    "expect": "11 {device_index:u8} {dpi_feature:u8} 2B",
                    "parse": { "offset": 5, "type": "u16be" }
                },
                "write": {
                    "send": "11 {device_index:u8} {dpi_feature:u8} 3B 00 {value:u16be}",
                    "expect": "11 {device_index:u8} {dpi_feature:u8} 3B"
                }
            },
            "polling_rate": {
                "kind": "enum",
                "unit": "Hz",
                "values": [
                    { "value": 1000, "wire": 1 },
                    { "value": 500, "wire": 2 },
                    { "value": 250, "wire": 4 },
                    { "value": 125, "wire": 8 }
                ],
                "read": {
                    "send": "11 {device_index:u8} {rate_feature:u8} 1B",
                    "expect": "11 {device_index:u8} {rate_feature:u8} 1B",
                    "parse": { "offset": 4, "type": "u8", "map": "wire" }
                },
                "write": {
                    "send": "11 {device_index:u8} {rate_feature:u8} 2B {value:wire:u8}",
                    "expect": "11 {device_index:u8} {rate_feature:u8} 2B"
                }
            }
        },
        "quirks": { "settle_ms": 20 }
    }"#;

    fn pad20(prefix: &[u8]) -> String {
        let mut buf = vec![0u8; 20];
        buf[..prefix.len()].copy_from_slice(prefix);
        format_hex(&buf)
    }

    fn exact_logitech_capture() -> Capture {
        Capture {
            schema_version: 0,
            device: CaptureDevice {
                vendor_id: 0x046D,
                product_id: 0xC547,
                usage_page: 0xFF00,
                usage: 0x0002,
            },
            steps: vec![
                CaptureStep {
                    action: "session".to_owned(),
                    frames: vec![
                        CaptureFrame {
                            dir: FrameDir::Out,
                            data: pad20(&[0x11, 0x01, 0x00, 0x0B, 0x22, 0x01]),
                        },
                        // Unrelated G HUB reply interleaved before our reply; must be skipped.
                        CaptureFrame {
                            dir: FrameDir::In,
                            data: pad20(&[0x11, 0x01, 0x00, 0x04, 0x99]),
                        },
                        CaptureFrame {
                            dir: FrameDir::In,
                            data: pad20(&[0x11, 0x01, 0x00, 0x0B, 0x07, 0x00, 0x02]),
                        },
                        CaptureFrame {
                            dir: FrameDir::Out,
                            data: pad20(&[0x11, 0x01, 0x00, 0x0B, 0x80, 0x60]),
                        },
                        CaptureFrame {
                            dir: FrameDir::In,
                            data: pad20(&[0x11, 0x01, 0x00, 0x0B, 0x0B, 0x00, 0x01]),
                        },
                    ],
                },
                CaptureStep {
                    action: "probe".to_owned(),
                    frames: vec![
                        CaptureFrame {
                            dir: FrameDir::Out,
                            data: pad20(&[0x11, 0x01, 0x07, 0x1B, 0x00]),
                        },
                        CaptureFrame {
                            dir: FrameDir::In,
                            data: pad20(&[0x11, 0x01, 0x07, 0x1B, 0x00, 0x00, 0x64]),
                        },
                    ],
                },
                CaptureStep {
                    action: "read dpi".to_owned(),
                    frames: vec![
                        CaptureFrame {
                            dir: FrameDir::Out,
                            data: pad20(&[0x11, 0x01, 0x07, 0x2B, 0x00]),
                        },
                        CaptureFrame {
                            dir: FrameDir::In,
                            data: pad20(&[0x11, 0x01, 0x07, 0x2B, 0x00, 0x03, 0x20]),
                        },
                    ],
                },
                CaptureStep {
                    action: "write dpi=1600".to_owned(),
                    frames: vec![
                        CaptureFrame {
                            dir: FrameDir::Out,
                            data: pad20(&[0x11, 0x01, 0x07, 0x3B, 0x00, 0x06, 0x40]),
                        },
                        CaptureFrame {
                            dir: FrameDir::In,
                            data: pad20(&[0x11, 0x01, 0x07, 0x3B, 0x00, 0x06, 0x40]),
                        },
                    ],
                },
                CaptureStep {
                    action: "read polling_rate".to_owned(),
                    frames: vec![
                        CaptureFrame {
                            dir: FrameDir::Out,
                            data: pad20(&[0x11, 0x01, 0x0B, 0x1B]),
                        },
                        CaptureFrame {
                            dir: FrameDir::In,
                            data: pad20(&[0x11, 0x01, 0x0B, 0x1B, 0x01]),
                        },
                    ],
                },
                CaptureStep {
                    action: "write polling_rate=500".to_owned(),
                    frames: vec![
                        CaptureFrame {
                            dir: FrameDir::Out,
                            data: pad20(&[0x11, 0x01, 0x0B, 0x2B, 0x02]),
                        },
                        CaptureFrame {
                            dir: FrameDir::In,
                            data: pad20(&[0x11, 0x01, 0x0B, 0x2B, 0x02]),
                        },
                    ],
                },
            ],
        }
    }

    #[test]
    fn exact_capture_passes_replay() {
        let m = module::load(LOGITECH_MODULE_JSON).unwrap();
        let capture = exact_logitech_capture();

        let report = check(&m, &capture);
        assert!(report.passed, "expected pass, got: {report:?}");
        assert_eq!(report.steps_checked, 5);
        assert_eq!(report.steps_skipped, 1);
        assert_eq!(report.frames_checked, 6);
        assert!(report.mismatches.is_empty());
        assert!(report.errors.is_empty());
    }

    #[test]
    fn single_changed_byte_reports_exact_mismatch() {
        let m = module::load(LOGITECH_MODULE_JSON).unwrap();
        let mut capture = exact_logitech_capture();

        // Mutate offset 6 of step 3 ("write dpi=1600") from 0x40 to 0x41.
        capture.steps[3].frames[0].data = pad20(&[0x11, 0x01, 0x07, 0x3B, 0x00, 0x06, 0x41]);

        let report = check(&m, &capture);
        assert!(!report.passed);
        assert!(report.errors.is_empty());
        assert_eq!(
            report.mismatches,
            vec![ReplayMismatch {
                step: 3,
                frame: 0,
                offset: 6,
                expected: Some(0x41),
                actual: Some(0x40),
            }]
        );
    }

    #[test]
    fn capture_json_roundtrip_strips_serials_and_paths() {
        let capture = exact_logitech_capture();
        let json = serde_json::to_string_pretty(&capture).unwrap();
        assert!(!json.contains("serial"));
        assert!(!json.contains("path"));
        assert!(json.contains("\"0x046D\""));

        let decoded = load_capture(&json).unwrap();
        assert_eq!(decoded, capture);
    }
}
