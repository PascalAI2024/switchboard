//! Read-only HID interface reachability probing.
//!
//! This module NEVER sends output reports or `SET_FEATURE` reports. It only
//! opens each interface, retrieves and parses its HID report descriptor, and
//! issues read-only `GET_FEATURE` queries for each declared Feature report ID.
//!
//! # Windows keyboard and mouse collections
//!
//! On Windows, the OS takes exclusive read/write ownership of top-level
//! keyboard (`0x0001:0x0006`) and mouse (`0x0001:0x0002`) collections to
//! prevent keylogging. Refusal to open those collections (or denial of read
//! operations on them) is an expected, valid result to record in the
//! reachability matrix, not a bug.

use serde::{Deserialize, Serialize};

use crate::CoreError;
use crate::descriptor::{self, ReportKind, ReportSummary};
use crate::hid::{self, HidDeviceInfo};

/// Result of attempting to open a HID interface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum OpenOutcome {
    Ok,
    Err { error: String },
}

/// Result of retrieving and parsing a HID report descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum DescriptorOutcome {
    Ok { len: usize },
    Err { error: String },
}

/// Result of a single read-only `get_feature_report` call for a declared Feature report ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeatureReadResult {
    pub report_id: u8,
    pub ok: bool,
    pub len: Option<usize>,
    pub error: Option<String>,
}

/// Read-only reachability probe summary for a single HID interface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReachabilityReport {
    pub device: HidDeviceInfo,
    pub open: OpenOutcome,
    pub descriptor: DescriptorOutcome,
    pub reports: Vec<ReportSummary>,
    pub feature_reads: Vec<FeatureReadResult>,
}

/// Probe a single HID interface without sending any output or set-feature reports.
///
/// On Windows, system keyboard and mouse top-level collections are expected to
/// refuse read/write access; that refusal is captured in [`ReachabilityReport::open`]
/// rather than returned as a fatal error.
pub fn probe_device(device: &HidDeviceInfo) -> ReachabilityReport {
    match hidapi::HidApi::new() {
        Ok(api) => probe_device_with_api(&api, device),
        Err(err) => ReachabilityReport {
            device: device.clone(),
            open: OpenOutcome::Err {
                error: err.to_string(),
            },
            descriptor: DescriptorOutcome::Err {
                error: "hidapi initialization failed".to_owned(),
            },
            reports: Vec::new(),
            feature_reads: Vec::new(),
        },
    }
}

/// Enumerate attached HID devices, optionally filter by `vid` and/or `pid`,
/// and run a read-only reachability probe on every matching interface.
pub fn probe_all(vid: Option<u16>, pid: Option<u16>) -> Result<Vec<ReachabilityReport>, CoreError> {
    let api = hidapi::HidApi::new()?;
    let devices = hid::enumerate_with_api(&api);
    let results = devices
        .into_iter()
        .filter(|d| vid.is_none_or(|v| d.vendor_id == v))
        .filter(|d| pid.is_none_or(|p| d.product_id == p))
        .map(|d| probe_device_with_api(&api, &d))
        .collect();
    Ok(results)
}

fn probe_device_with_api(api: &hidapi::HidApi, device: &HidDeviceInfo) -> ReachabilityReport {
    let handle = match hid::open_with_api(api, &device.path) {
        Ok(handle) => handle,
        Err(err) => {
            return ReachabilityReport {
                device: device.clone(),
                open: OpenOutcome::Err {
                    error: err.to_string(),
                },
                descriptor: DescriptorOutcome::Err {
                    error: "device not opened".to_owned(),
                },
                reports: Vec::new(),
                feature_reads: Vec::new(),
            };
        }
    };

    let raw_descriptor = match handle.get_report_descriptor() {
        Ok(bytes) => bytes,
        Err(err) => {
            return ReachabilityReport {
                device: device.clone(),
                open: OpenOutcome::Ok,
                descriptor: DescriptorOutcome::Err {
                    error: err.to_string(),
                },
                reports: Vec::new(),
                feature_reads: Vec::new(),
            };
        }
    };

    let desc_len = raw_descriptor.len();
    let reports = match descriptor::parse(&raw_descriptor) {
        Ok(parsed) => parsed,
        Err(err) => {
            return ReachabilityReport {
                device: device.clone(),
                open: OpenOutcome::Ok,
                descriptor: DescriptorOutcome::Err {
                    error: format!("read {desc_len} bytes, parse failed: {err}"),
                },
                reports: Vec::new(),
                feature_reads: Vec::new(),
            };
        }
    };

    // Windows IOCTL_HID_GET_FEATURE requires the buffer to be at least as large
    // as the collection's maximum FeatureReportByteLength (data bytes + 1 ID byte).
    let feature_buf_len = reports
        .iter()
        .filter(|r| r.kind == ReportKind::Feature)
        .map(|r| r.data_bytes() + 1)
        .max()
        .unwrap_or(65)
        .max(65);

    let mut feature_reads = Vec::new();
    for report in reports.iter().filter(|r| r.kind == ReportKind::Feature) {
        let mut buf = vec![0u8; feature_buf_len];
        buf[0] = report.report_id;
        match handle.get_feature_report(&mut buf) {
            Ok(read_len) => feature_reads.push(FeatureReadResult {
                report_id: report.report_id,
                ok: true,
                len: Some(read_len),
                error: None,
            }),
            Err(err) => feature_reads.push(FeatureReadResult {
                report_id: report.report_id,
                ok: false,
                len: None,
                error: Some(err.to_string()),
            }),
        }
    }

    ReachabilityReport {
        device: device.clone(),
        open: OpenOutcome::Ok,
        descriptor: DescriptorOutcome::Ok { len: desc_len },
        reports,
        feature_reads,
    }
}
