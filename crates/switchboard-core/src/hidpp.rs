//! Logitech HID++ 2.0 protocol codec, transport abstraction, and feature helpers.
//!
//! On Windows, Logitech receivers expose short (`0x10`) and long (`0x11`) HID++
//! reports on two separate vendor collections under usage page `0xFF00`
//! (`usage 0x0001` = short, `usage 0x0002` = long). This module always targets
//! the long collection and exchanges 20-byte long reports (`0x11`), filtering
//! incoming traffic so concurrent vendor software (such as Logitech G HUB) and
//! asynchronous device notifications on the same handle are safely ignored.

use std::cell::RefCell;
use std::fmt;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::CoreError;
use crate::hid::{self, HidDeviceInfo, HidHandle};

/// HID++ short report ID (7 bytes total: 4-byte header + 3 param bytes).
pub const REPORT_ID_SHORT: u8 = 0x10;
/// HID++ long report ID (20 bytes total: 4-byte header + 16 param bytes).
pub const REPORT_ID_LONG: u8 = 0x11;
/// Total byte length of a short HID++ report including the Report ID byte.
pub const SHORT_LEN: usize = 7;
/// Total byte length of a long HID++ report including the Report ID byte.
pub const LONG_LEN: usize = 20;
/// Software identifier placed in the low nibble of byte 3 (`(function << 4) | sw_id`).
pub const SW_ID: u8 = 0x0B;

/// Vendor-defined HID usage page used by Logitech HID++ collections.
pub const HIDPP_USAGE_PAGE: u16 = 0xFF00;
/// HID usage for the short-report (`0x10`) collection on Windows.
pub const HIDPP_USAGE_SHORT: u16 = 0x0001;
/// HID usage for the long-report (`0x11`) collection on Windows.
pub const HIDPP_USAGE_LONG: u16 = 0x0002;

/// Default request/response timeout in milliseconds.
pub const DEFAULT_TIMEOUT_MS: i32 = 1000;

/// Device index used by direct/wired HID++ devices.
pub const DEVICE_INDEX_WIRED: u8 = 0xFF;
/// Receiver-paired device indices (Unifying / Bolt / Lightspeed receivers).
pub const RECEIVER_DEVICE_INDICES: [u8; 6] = [1, 2, 3, 4, 5, 6];

/// Feature index marker in byte 2 indicating a HID++ 2.0 error reply.
pub const HIDPP20_ERROR_TAG: u8 = 0xFF;
/// Sub-ID marker in byte 2 indicating a HID++ 1.0 error reply.
pub const HIDPP10_ERROR_TAG: u8 = 0x8F;

// Well-known HID++ 2.0 feature IDs.
pub const FEATURE_IROOT: u16 = 0x0000;
pub const FEATURE_IFEATURE_SET: u16 = 0x0001;
pub const FEATURE_DEVICE_FW_VERSION: u16 = 0x0003;
pub const FEATURE_DEVICE_NAME: u16 = 0x0005;
pub const FEATURE_DFU_CONTROL: u16 = 0x00C2;
pub const FEATURE_BATTERY_STATUS: u16 = 0x1000;
pub const FEATURE_UNIFIED_BATTERY: u16 = 0x1004;
pub const FEATURE_REPROG_CONTROLS_V4: u16 = 0x1B04;
pub const FEATURE_ADJUSTABLE_DPI: u16 = 0x2201;
pub const FEATURE_REPORT_RATE: u16 = 0x8060;
pub const FEATURE_EXTENDED_REPORT_RATE: u16 = 0x8061;
pub const FEATURE_COLOR_LED_EFFECTS: u16 = 0x8070;
pub const FEATURE_ONBOARD_PROFILES: u16 = 0x8100;

/// Look up a human-readable name for common HID++ 2.0 feature IDs.
pub fn known_feature_name(feature_id: u16) -> Option<&'static str> {
    match feature_id {
        FEATURE_IROOT => Some("IRoot"),
        FEATURE_IFEATURE_SET => Some("IFeatureSet"),
        FEATURE_DEVICE_FW_VERSION => Some("DeviceFwVersion"),
        FEATURE_DEVICE_NAME => Some("DeviceName"),
        FEATURE_DFU_CONTROL => Some("DFUControl"),
        FEATURE_BATTERY_STATUS => Some("BatteryStatus"),
        FEATURE_UNIFIED_BATTERY => Some("UnifiedBattery"),
        FEATURE_REPROG_CONTROLS_V4 => Some("ReprogControlsV4"),
        FEATURE_ADJUSTABLE_DPI => Some("AdjustableDPI"),
        FEATURE_REPORT_RATE => Some("ReportRate"),
        FEATURE_EXTENDED_REPORT_RATE => Some("ExtendedReportRate"),
        FEATURE_COLOR_LED_EFFECTS => Some("ColorLedEffects"),
        FEATURE_ONBOARD_PROFILES => Some("OnboardProfiles"),
        _ => None,
    }
}

/// HID++ 2.0 error codes (byte 5 of a `feature_index = 0xFF` reply).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Hidpp20ErrorCode {
    NoError,
    Unknown,
    InvalidArgument,
    OutOfRange,
    HardwareError,
    LogitechInternal,
    InvalidFeatureIndex,
    InvalidFunctionId,
    Busy,
    Unsupported,
    Other(u8),
}

impl From<u8> for Hidpp20ErrorCode {
    fn from(code: u8) -> Self {
        match code {
            0x00 => Self::NoError,
            0x01 => Self::Unknown,
            0x02 => Self::InvalidArgument,
            0x03 => Self::OutOfRange,
            0x04 => Self::HardwareError,
            0x05 => Self::LogitechInternal,
            0x06 => Self::InvalidFeatureIndex,
            0x07 => Self::InvalidFunctionId,
            0x08 => Self::Busy,
            0x09 => Self::Unsupported,
            other => Self::Other(other),
        }
    }
}

impl Hidpp20ErrorCode {
    pub fn as_u8(self) -> u8 {
        match self {
            Self::NoError => 0x00,
            Self::Unknown => 0x01,
            Self::InvalidArgument => 0x02,
            Self::OutOfRange => 0x03,
            Self::HardwareError => 0x04,
            Self::LogitechInternal => 0x05,
            Self::InvalidFeatureIndex => 0x06,
            Self::InvalidFunctionId => 0x07,
            Self::Busy => 0x08,
            Self::Unsupported => 0x09,
            Self::Other(v) => v,
        }
    }
}

impl fmt::Display for Hidpp20ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoError => write!(f, "no error (0x00)"),
            Self::Unknown => write!(f, "unknown (0x01)"),
            Self::InvalidArgument => write!(f, "invalid argument (0x02)"),
            Self::OutOfRange => write!(f, "out of range (0x03)"),
            Self::HardwareError => write!(f, "hardware error (0x04)"),
            Self::LogitechInternal => write!(f, "Logitech internal (0x05)"),
            Self::InvalidFeatureIndex => write!(f, "invalid feature index (0x06)"),
            Self::InvalidFunctionId => write!(f, "invalid function ID (0x07)"),
            Self::Busy => write!(f, "busy (0x08)"),
            Self::Unsupported => write!(f, "unsupported (0x09)"),
            Self::Other(v) => write!(f, "error 0x{v:02x}"),
        }
    }
}

/// HID++ 1.0 error codes (byte 5 of a `sub_id = 0x8F` reply).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Hidpp10ErrorCode {
    Success,
    InvalidSubId,
    InvalidAddress,
    InvalidValue,
    ConnectFail,
    TooManyDevices,
    AlreadyExists,
    Busy,
    UnknownDevice,
    ResourceError,
    RequestUnavailable,
    InvalidParamValue,
    WrongPinCode,
    Other(u8),
}

impl From<u8> for Hidpp10ErrorCode {
    fn from(code: u8) -> Self {
        match code {
            0x01 => Self::Success,
            0x02 => Self::InvalidSubId,
            0x03 => Self::InvalidAddress,
            0x04 => Self::InvalidValue,
            0x05 => Self::ConnectFail,
            0x06 => Self::TooManyDevices,
            0x07 => Self::AlreadyExists,
            0x08 => Self::Busy,
            0x09 => Self::UnknownDevice,
            0x0A => Self::ResourceError,
            0x0B => Self::RequestUnavailable,
            0x0C => Self::InvalidParamValue,
            0x0D => Self::WrongPinCode,
            other => Self::Other(other),
        }
    }
}

impl Hidpp10ErrorCode {
    pub fn as_u8(self) -> u8 {
        match self {
            Self::Success => 0x01,
            Self::InvalidSubId => 0x02,
            Self::InvalidAddress => 0x03,
            Self::InvalidValue => 0x04,
            Self::ConnectFail => 0x05,
            Self::TooManyDevices => 0x06,
            Self::AlreadyExists => 0x07,
            Self::Busy => 0x08,
            Self::UnknownDevice => 0x09,
            Self::ResourceError => 0x0A,
            Self::RequestUnavailable => 0x0B,
            Self::InvalidParamValue => 0x0C,
            Self::WrongPinCode => 0x0D,
            Self::Other(v) => v,
        }
    }
}

impl fmt::Display for Hidpp10ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Success => write!(f, "success (0x01)"),
            Self::InvalidSubId => write!(f, "invalid sub-ID (0x02)"),
            Self::InvalidAddress => write!(f, "invalid address (0x03)"),
            Self::InvalidValue => write!(f, "invalid value (0x04)"),
            Self::ConnectFail => write!(f, "connect fail (0x05)"),
            Self::TooManyDevices => write!(f, "too many devices (0x06)"),
            Self::AlreadyExists => write!(f, "already exists (0x07)"),
            Self::Busy => write!(f, "busy (0x08)"),
            Self::UnknownDevice => write!(f, "unknown device (0x09)"),
            Self::ResourceError => write!(f, "resource error (0x0a)"),
            Self::RequestUnavailable => write!(f, "request unavailable (0x0b)"),
            Self::InvalidParamValue => write!(f, "invalid parameter value (0x0c)"),
            Self::WrongPinCode => write!(f, "wrong PIN code (0x0d)"),
            Self::Other(v) => write!(f, "error 0x{v:02x}"),
        }
    }
}

/// Decoded HID++ 2.0 error reply (`byte[2] == 0xFF`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hidpp20ErrorReply {
    pub device_index: u8,
    pub feature_index: u8,
    pub function: u8,
    pub sw_id: u8,
    pub code: Hidpp20ErrorCode,
}

impl fmt::Display for Hidpp20ErrorReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "HID++ 2.0 error on device 0x{:02x} feature 0x{:02x} fn {} (sw 0x{:x}): {}",
            self.device_index, self.feature_index, self.function, self.sw_id, self.code
        )
    }
}

/// Decoded HID++ 1.0 error reply (`byte[2] == 0x8F`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hidpp10ErrorReply {
    pub device_index: u8,
    pub sub_id: u8,
    pub address: u8,
    pub code: Hidpp10ErrorCode,
}

impl fmt::Display for Hidpp10ErrorReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "HID++ 1.0 error on device 0x{:02x} sub_id 0x{:02x} addr 0x{:02x}: {}",
            self.device_index, self.sub_id, self.address, self.code
        )
    }
}

/// Errors returned by HID++ encoding, decoding, transport, and feature operations.
#[derive(Debug, thiserror::Error)]
pub enum HidppError {
    #[error("invalid HID++ argument: {0}")]
    InvalidArgument(String),

    #[error("invalid HID++ packet: {0}")]
    InvalidPacket(String),

    #[error("HID++ transport error: {0}")]
    Transport(String),

    #[error(
        "HID++ request timed out (device 0x{device_index:02x}, feature 0x{feature_index:02x}, fn {function})"
    )]
    Timeout {
        device_index: u8,
        feature_index: u8,
        function: u8,
    },

    #[error("{0}")]
    Protocol20(Hidpp20ErrorReply),

    #[error("{0}")]
    Protocol10(Hidpp10ErrorReply),

    #[error("HID++ feature 0x{0:04x} is not supported by this device")]
    FeatureNotSupported(u16),

    #[error("unexpected HID++ response payload: {0}")]
    InvalidResponse(String),
}

/// Decoded normal HID++ 2.0 message (short or long report).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub report_id: u8,
    pub device_index: u8,
    pub feature_index: u8,
    pub function: u8,
    pub sw_id: u8,
    pub params: Vec<u8>,
}

/// Any decoded HID++ packet: normal message, HID++ 2.0 error, or HID++ 1.0 error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodedPacket {
    Message(Message),
    Hidpp20Error(Hidpp20ErrorReply),
    Hidpp10Error(Hidpp10ErrorReply),
}

/// Encode a 7-byte short HID++ report (`0x10`), zero-padding trailing parameter bytes.
pub fn encode_short(
    device_index: u8,
    feature_index: u8,
    function: u8,
    sw_id: u8,
    params: &[u8],
) -> Result<[u8; SHORT_LEN], HidppError> {
    validate_nibbles(function, sw_id)?;
    if params.len() > SHORT_LEN - 4 {
        return Err(HidppError::InvalidArgument(format!(
            "short HID++ report accepts at most {} param bytes, got {}",
            SHORT_LEN - 4,
            params.len()
        )));
    }
    let mut out = [0u8; SHORT_LEN];
    out[0] = REPORT_ID_SHORT;
    out[1] = device_index;
    out[2] = feature_index;
    out[3] = (function << 4) | sw_id;
    out[4..4 + params.len()].copy_from_slice(params);
    Ok(out)
}

/// Encode a 20-byte long HID++ report (`0x11`), zero-padding trailing parameter bytes.
pub fn encode_long(
    device_index: u8,
    feature_index: u8,
    function: u8,
    sw_id: u8,
    params: &[u8],
) -> Result<[u8; LONG_LEN], HidppError> {
    validate_nibbles(function, sw_id)?;
    if params.len() > LONG_LEN - 4 {
        return Err(HidppError::InvalidArgument(format!(
            "long HID++ report accepts at most {} param bytes, got {}",
            LONG_LEN - 4,
            params.len()
        )));
    }
    let mut out = [0u8; LONG_LEN];
    out[0] = REPORT_ID_LONG;
    out[1] = device_index;
    out[2] = feature_index;
    out[3] = (function << 4) | sw_id;
    out[4..4 + params.len()].copy_from_slice(params);
    Ok(out)
}

/// Encode a [`Message`] into its wire representation (`0x10` = 7 bytes, `0x11` = 20 bytes).
pub fn encode(msg: &Message) -> Result<Vec<u8>, HidppError> {
    match msg.report_id {
        REPORT_ID_SHORT => encode_short(
            msg.device_index,
            msg.feature_index,
            msg.function,
            msg.sw_id,
            &msg.params,
        )
        .map(|arr| arr.to_vec()),
        REPORT_ID_LONG => encode_long(
            msg.device_index,
            msg.feature_index,
            msg.function,
            msg.sw_id,
            &msg.params,
        )
        .map(|arr| arr.to_vec()),
        other => Err(HidppError::InvalidArgument(format!(
            "unsupported HID++ report ID 0x{other:02x}"
        ))),
    }
}

/// Decode a raw HID++ report (`0x10` or `0x11`) into a message or typed error reply.
pub fn decode(raw: &[u8]) -> Result<DecodedPacket, HidppError> {
    if raw.is_empty() {
        return Err(HidppError::InvalidPacket("empty HID++ packet".to_owned()));
    }
    let expected_len = match raw[0] {
        REPORT_ID_SHORT => SHORT_LEN,
        REPORT_ID_LONG => LONG_LEN,
        other => {
            return Err(HidppError::InvalidPacket(format!(
                "not a HID++ report ID: 0x{other:02x}"
            )));
        }
    };
    if raw.len() < expected_len {
        return Err(HidppError::InvalidPacket(format!(
            "truncated HID++ report 0x{:02x}: expected at least {expected_len} bytes, got {}",
            raw[0],
            raw.len()
        )));
    }

    let device_index = raw[1];
    let byte2 = raw[2];

    if byte2 == HIDPP20_ERROR_TAG {
        return Ok(DecodedPacket::Hidpp20Error(Hidpp20ErrorReply {
            device_index,
            feature_index: raw[3],
            function: (raw[4] >> 4) & 0x0F,
            sw_id: raw[4] & 0x0F,
            code: Hidpp20ErrorCode::from(raw[5]),
        }));
    }

    if byte2 == HIDPP10_ERROR_TAG {
        return Ok(DecodedPacket::Hidpp10Error(Hidpp10ErrorReply {
            device_index,
            sub_id: raw[3],
            address: raw[4],
            code: Hidpp10ErrorCode::from(raw[5]),
        }));
    }

    Ok(DecodedPacket::Message(Message {
        report_id: raw[0],
        device_index,
        feature_index: byte2,
        function: (raw[3] >> 4) & 0x0F,
        sw_id: raw[3] & 0x0F,
        params: raw[4..expected_len].to_vec(),
    }))
}

fn validate_nibbles(function: u8, sw_id: u8) -> Result<(), HidppError> {
    if function > 0x0F {
        return Err(HidppError::InvalidArgument(format!(
            "HID++ function {function} exceeds 4-bit range (0..=15)"
        )));
    }
    if sw_id > 0x0F {
        return Err(HidppError::InvalidArgument(format!(
            "HID++ sw_id {sw_id} exceeds 4-bit range (0..=15)"
        )));
    }
    Ok(())
}

/// Abstract HID++ packet transport so protocol logic is testable without hardware.
pub trait Transport {
    fn write(&self, data: &[u8]) -> Result<(), HidppError>;
    fn read_timeout(&self, buf: &mut [u8], ms: i32) -> Result<usize, HidppError>;
}

impl<T: Transport + ?Sized> Transport for &T {
    fn write(&self, data: &[u8]) -> Result<(), HidppError> {
        (**self).write(data)
    }

    fn read_timeout(&self, buf: &mut [u8], ms: i32) -> Result<usize, HidppError> {
        (**self).read_timeout(buf, ms)
    }
}

/// [`Transport`] implementation backed by an opened `hidapi` handle.
#[derive(Debug)]
pub struct HidApiTransport {
    handle: HidHandle,
}

impl HidApiTransport {
    pub fn new(handle: HidHandle) -> Self {
        Self { handle }
    }

    pub fn into_handle(self) -> HidHandle {
        self.handle
    }
}

impl Transport for HidApiTransport {
    fn write(&self, data: &[u8]) -> Result<(), HidppError> {
        self.handle
            .write(data)
            .map(|_| ())
            .map_err(|err| HidppError::Transport(err.to_string()))
    }

    fn read_timeout(&self, buf: &mut [u8], ms: i32) -> Result<usize, HidppError> {
        self.handle
            .read_timeout(buf, ms)
            .map_err(|err| HidppError::Transport(err.to_string()))
    }
}

/// One frame captured by [`RecordingTransport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedFrame {
    pub is_out: bool,
    pub data: Vec<u8>,
}

/// Group of frames recorded under a single action label by [`RecordingTransport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedStep {
    pub action: String,
    pub frames: Vec<RecordedFrame>,
}

/// Pass-through [`Transport`] wrapper that records every sent and received frame,
/// grouped by action label, without altering the underlying transport's behavior.
#[derive(Debug)]
pub struct RecordingTransport<T> {
    inner: T,
    steps: RefCell<Vec<RecordedStep>>,
}

impl<T> RecordingTransport<T> {
    pub fn new(inner: T) -> Self {
        Self {
            inner,
            steps: RefCell::new(Vec::new()),
        }
    }

    /// Start recording subsequent frames under a new action label.
    pub fn begin_step(&self, action: impl Into<String>) {
        self.steps.borrow_mut().push(RecordedStep {
            action: action.into(),
            frames: Vec::new(),
        });
    }

    /// Snapshot all recorded steps so far.
    pub fn steps(&self) -> Vec<RecordedStep> {
        self.steps.borrow().clone()
    }

    pub fn into_inner(self) -> T {
        self.inner
    }

    fn record(&self, is_out: bool, bytes: &[u8]) {
        let mut steps = self.steps.borrow_mut();
        if steps.is_empty() {
            steps.push(RecordedStep {
                action: "unlabeled".to_owned(),
                frames: Vec::new(),
            });
        }
        if let Some(current) = steps.last_mut() {
            current.frames.push(RecordedFrame {
                is_out,
                data: bytes.to_vec(),
            });
        }
    }
}

impl<T: Transport> Transport for RecordingTransport<T> {
    fn write(&self, data: &[u8]) -> Result<(), HidppError> {
        self.inner.write(data)?;
        self.record(true, data);
        Ok(())
    }

    fn read_timeout(&self, buf: &mut [u8], ms: i32) -> Result<usize, HidppError> {
        let n = self.inner.read_timeout(buf, ms)?;
        if n > 0 {
            self.record(false, &buf[..n]);
        }
        Ok(n)
    }
}

/// Select the HID++ long-report collection (`usage_page == 0xFF00, usage == 0x0002`)
/// for a given `(vid, pid)` from an enumerated device list.
///
/// Falls back to a non-short vendor `0xFF00` collection only if no explicit
/// `0x0002` long collection is present (never selects the short-only `0x0001`
/// collection).
pub fn find_long_collection(
    devices: &[HidDeviceInfo],
    vid: u16,
    pid: u16,
) -> Option<&HidDeviceInfo> {
    let exact = devices.iter().find(|d| {
        d.vendor_id == vid
            && d.product_id == pid
            && d.usage_page == HIDPP_USAGE_PAGE
            && d.usage == HIDPP_USAGE_LONG
    });
    if exact.is_some() {
        return exact;
    }

    devices.iter().find(|d| {
        d.vendor_id == vid
            && d.product_id == pid
            && d.usage_page == HIDPP_USAGE_PAGE
            && d.usage != HIDPP_USAGE_SHORT
    })
}

/// Enumerate HID devices, locate the HID++ long-report collection for `(vid, pid)`,
/// and open it as a [`HidApiTransport`].
pub fn open_long_collection(
    vid: u16,
    pid: u16,
) -> Result<(HidDeviceInfo, HidApiTransport), CoreError> {
    let api = hidapi::HidApi::new()?;
    let devices = hid::enumerate_with_api(&api);
    let info = find_long_collection(&devices, vid, pid)
        .cloned()
        .ok_or_else(|| {
            CoreError::DeviceNotFound(format!(
                "no HID++ long collection (usage page 0x{HIDPP_USAGE_PAGE:04x}, usage 0x{HIDPP_USAGE_LONG:04x}) found for {vid:04x}:{pid:04x}"
            ))
        })?;
    let handle = hid::open_with_api(&api, &info.path)?;
    Ok((info, HidApiTransport::new(handle)))
}

/// Open a specific HID path directly as a [`HidApiTransport`].
pub fn open_path(path: &str) -> Result<HidApiTransport, CoreError> {
    let handle = hid::open(path)?;
    Ok(HidApiTransport::new(handle))
}

/// HID++ protocol version returned by `IRoot::getProtocolVersion` (ping).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProtocolVersion {
    pub major: u8,
    pub minor: u8,
}

impl fmt::Display for ProtocolVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// One entry in a device's HID++ 2.0 feature table (`IFeatureSet 0x0001`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeatureEntry {
    pub index: u8,
    pub id: u16,
    pub name: Option<String>,
    pub flags: u8,
    pub version: u8,
}

/// Entry in a decoded `AdjustableDPI (0x2201)` supported DPI list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DpiEntry {
    Value { dpi: u16 },
    Range { min: u16, max: u16, step: u16 },
}

/// Supported DPI values and/or ranges advertised by a sensor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DpiList {
    pub entries: Vec<DpiEntry>,
}

impl DpiList {
    /// Returns `true` if `dpi` is explicitly advertised as a discrete value or
    /// falls cleanly on a step boundary of an advertised range.
    pub fn contains(&self, dpi: u16) -> bool {
        self.entries.iter().any(|entry| match *entry {
            DpiEntry::Value { dpi: v } => v == dpi,
            DpiEntry::Range { min, max, step } => {
                step > 0 && dpi >= min && dpi <= max && (dpi - min).is_multiple_of(step)
            }
        })
    }
}

impl fmt::Display for DpiList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (idx, entry) in self.entries.iter().enumerate() {
            if idx > 0 {
                write!(f, ", ")?;
            }
            match *entry {
                DpiEntry::Value { dpi } => write!(f, "{dpi}")?,
                DpiEntry::Range { min, max, step } => write!(f, "{min}..={max} (step {step})")?,
            }
        }
        Ok(())
    }
}

/// Current (and optional default) DPI for a mouse sensor (`0x2201` function 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SensorDpi {
    pub sensor_index: u8,
    pub dpi: u16,
    pub default_dpi: Option<u16>,
}

/// Decode the big-endian `u16` DPI list payload from `AdjustableDPI (0x2201)` function 1.
///
/// The list terminates at `0x0000`. A value with the top three bits set
/// (`0xE000 | step`) specifies a range from the previous value to the next
/// value in increments of `step`.
pub fn decode_dpi_list(params: &[u8]) -> Result<DpiList, HidppError> {
    let mut words = Vec::with_capacity(params.len() / 2);
    for chunk in params.as_chunks::<2>().0 {
        let word = u16::from_be_bytes(*chunk);
        if word == 0 {
            break;
        }
        words.push(word);
    }

    let mut entries: Vec<DpiEntry> = Vec::new();
    let mut i = 0usize;
    while i < words.len() {
        let word = words[i];
        if (word & 0xE000) == 0xE000 {
            let step = word & 0x1FFF;
            if step == 0 {
                return Err(HidppError::InvalidResponse(
                    "DPI range step cannot be 0".to_owned(),
                ));
            }
            let min = match entries.last().copied() {
                Some(DpiEntry::Value { dpi }) => {
                    entries.pop();
                    dpi
                }
                Some(DpiEntry::Range { max, .. }) => max,
                None => {
                    return Err(HidppError::InvalidResponse(
                        "DPI range marker without preceding minimum value".to_owned(),
                    ));
                }
            };
            i += 1;
            let Some(max) = words.get(i).copied() else {
                return Err(HidppError::InvalidResponse(
                    "DPI range marker without following maximum value".to_owned(),
                ));
            };
            if (max & 0xE000) == 0xE000 {
                return Err(HidppError::InvalidResponse(
                    "consecutive DPI range markers".to_owned(),
                ));
            }
            if max < min {
                return Err(HidppError::InvalidResponse(format!(
                    "DPI range max ({max}) is less than min ({min})"
                )));
            }
            entries.push(DpiEntry::Range { min, max, step });
        } else {
            entries.push(DpiEntry::Value { dpi: word });
        }
        i += 1;
    }

    Ok(DpiList { entries })
}

/// Decode the `ReportRate (0x8060)` function 0 bitmask into supported polling
/// intervals in milliseconds (`bit n` => `(n + 1)` ms).
pub fn decode_report_rate_list(bitmask: u8) -> Vec<u8> {
    let mut rates = Vec::new();
    for bit in 0..8u8 {
        if (bitmask & (1u8 << bit)) != 0 {
            rates.push(bit + 1);
        }
    }
    rates
}

/// Synchronous HID++ 2.0 client over any [`Transport`].
#[derive(Debug)]
pub struct Client<T: Transport> {
    transport: T,
    sw_id: u8,
    timeout_ms: i32,
}

impl<T: Transport> Client<T> {
    /// Create a client using `sw_id = 0x0B` and the default 1000 ms timeout.
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            sw_id: SW_ID,
            timeout_ms: DEFAULT_TIMEOUT_MS,
        }
    }

    /// Override the per-request timeout in milliseconds.
    pub fn with_timeout_ms(mut self, timeout_ms: i32) -> Self {
        self.timeout_ms = timeout_ms.max(1);
        self
    }

    /// Access the underlying transport.
    pub fn transport(&self) -> &T {
        &self.transport
    }

    /// Send a long (`0x11`) HID++ 2.0 request and wait for its matching reply
    /// or matching error reply, skipping unrelated reports on the handle.
    pub fn request(
        &self,
        device_index: u8,
        feature_index: u8,
        function: u8,
        params: &[u8],
    ) -> Result<Message, HidppError> {
        let packet = encode_long(device_index, feature_index, function, self.sw_id, params)?;
        self.transport.write(&packet)?;

        let expected_addr = (function << 4) | self.sw_id;
        let deadline = Instant::now() + Duration::from_millis(self.timeout_ms as u64);
        let mut buf = [0u8; 64];

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(HidppError::Timeout {
                    device_index,
                    feature_index,
                    function,
                });
            }
            let wait_ms = remaining.as_millis().clamp(1, i32::MAX as u128) as i32;

            let n = self.transport.read_timeout(&mut buf, wait_ms)?;
            if n == 0 {
                return Err(HidppError::Timeout {
                    device_index,
                    feature_index,
                    function,
                });
            }

            let decoded = match decode(&buf[..n]) {
                Ok(pkt) => pkt,
                Err(_) => continue,
            };

            match decoded {
                DecodedPacket::Message(msg) => {
                    if msg.device_index == device_index
                        && msg.feature_index == feature_index
                        && msg.function == function
                        && msg.sw_id == self.sw_id
                    {
                        return Ok(msg);
                    }
                }
                DecodedPacket::Hidpp20Error(err) => {
                    if err.device_index == device_index
                        && err.feature_index == feature_index
                        && err.function == function
                        && err.sw_id == self.sw_id
                    {
                        return Err(HidppError::Protocol20(err));
                    }
                }
                DecodedPacket::Hidpp10Error(err) => {
                    if err.device_index == device_index
                        && err.sub_id == feature_index
                        && err.address == expected_addr
                    {
                        return Err(HidppError::Protocol10(err));
                    }
                }
            }
        }
    }

    /// Ping a device index via `IRoot (index 0)` function 1 (`getProtocolVersion`).
    ///
    /// Returns `Ok(None)` when no device responds at `device_index` (timeout,
    /// HID++ 1.0 `UnknownDevice`, or `ResourceError`). A HID++ 1.0 `InvalidSubId`
    /// reply indicates a HID++ 1.0 device (`ProtocolVersion { major: 1, minor: 0 }`).
    pub fn ping(&self, device_index: u8) -> Result<Option<ProtocolVersion>, HidppError> {
        const PING_MARKER: u8 = 0xAA;
        match self.request(device_index, 0x00, 1, &[0x00, 0x00, PING_MARKER]) {
            Ok(reply) => {
                if reply.params.len() < 3 {
                    return Err(HidppError::InvalidResponse(
                        "ping reply shorter than 3 param bytes".to_owned(),
                    ));
                }
                Ok(Some(ProtocolVersion {
                    major: reply.params[0],
                    minor: reply.params[1],
                }))
            }
            Err(HidppError::Timeout { .. }) => Ok(None),
            Err(HidppError::Protocol10(err))
                if matches!(
                    err.code,
                    Hidpp10ErrorCode::UnknownDevice | Hidpp10ErrorCode::ResourceError
                ) =>
            {
                Ok(None)
            }
            Err(HidppError::Protocol10(err)) if err.code == Hidpp10ErrorCode::InvalidSubId => {
                Ok(Some(ProtocolVersion { major: 1, minor: 0 }))
            }
            Err(other) => Err(other),
        }
    }

    /// Resolve a HID++ 2.0 feature ID to its runtime feature index via `IRoot` function 0.
    ///
    /// Returns `Ok(None)` when the device reports index `0` (unsupported).
    pub fn get_feature(&self, device_index: u8, feature_id: u16) -> Result<Option<u8>, HidppError> {
        let [hi, lo] = feature_id.to_be_bytes();
        let reply = self.request(device_index, 0x00, 0, &[hi, lo, 0x00])?;
        if reply.params.is_empty() {
            return Err(HidppError::InvalidResponse(
                "getFeature reply had no param bytes".to_owned(),
            ));
        }
        let idx = reply.params[0];
        if idx == 0 { Ok(None) } else { Ok(Some(idx)) }
    }

    /// Enumerate all HID++ 2.0 features supported by `device_index` via `IFeatureSet (0x0001)`.
    pub fn list_features(&self, device_index: u8) -> Result<Vec<FeatureEntry>, HidppError> {
        let feat_set_idx = self.require_feature(device_index, FEATURE_IFEATURE_SET)?;
        let count_reply = self.request(device_index, feat_set_idx, 0, &[])?;
        if count_reply.params.is_empty() {
            return Err(HidppError::InvalidResponse(
                "IFeatureSet::getCount reply had no param bytes".to_owned(),
            ));
        }
        let count = count_reply.params[0];

        let mut features = Vec::with_capacity(usize::from(count) + 1);
        features.push(FeatureEntry {
            index: 0,
            id: FEATURE_IROOT,
            name: known_feature_name(FEATURE_IROOT).map(str::to_owned),
            flags: 0,
            version: 0,
        });

        for idx in 1..=count {
            let reply = self.request(device_index, feat_set_idx, 1, &[idx])?;
            if reply.params.len() < 3 {
                return Err(HidppError::InvalidResponse(format!(
                    "IFeatureSet::getFeatureID({idx}) reply too short"
                )));
            }
            let id = u16::from_be_bytes([reply.params[0], reply.params[1]]);
            let flags = reply.params[2];
            let version = reply.params.get(3).copied().unwrap_or(0);
            features.push(FeatureEntry {
                index: idx,
                id,
                name: known_feature_name(id).map(str::to_owned),
                flags,
                version,
            });
        }

        Ok(features)
    }

    /// Query the number of adjustable DPI sensors (`0x2201` function 0).
    pub fn dpi_sensor_count(&self, device_index: u8) -> Result<u8, HidppError> {
        let feat_idx = self.require_feature(device_index, FEATURE_ADJUSTABLE_DPI)?;
        self.dpi_sensor_count_at(device_index, feat_idx)
    }

    /// Query the number of adjustable DPI sensors using a pre-resolved feature index.
    pub fn dpi_sensor_count_at(
        &self,
        device_index: u8,
        feature_index: u8,
    ) -> Result<u8, HidppError> {
        let reply = self.request(device_index, feature_index, 0, &[])?;
        reply.params.first().copied().ok_or_else(|| {
            HidppError::InvalidResponse("AdjustableDPI::getSensorCount reply empty".to_owned())
        })
    }

    /// Query the advertised DPI values/ranges for `sensor_index` (`0x2201` function 1).
    pub fn get_dpi_list(&self, device_index: u8, sensor_index: u8) -> Result<DpiList, HidppError> {
        let feat_idx = self.require_feature(device_index, FEATURE_ADJUSTABLE_DPI)?;
        self.get_dpi_list_at(device_index, feat_idx, sensor_index)
    }

    /// Query the advertised DPI values/ranges using a pre-resolved feature index.
    pub fn get_dpi_list_at(
        &self,
        device_index: u8,
        feature_index: u8,
        sensor_index: u8,
    ) -> Result<DpiList, HidppError> {
        let reply = self.request(device_index, feature_index, 1, &[sensor_index])?;
        // params[0] echoes the sensor index; the DPI list starts at params[1].
        decode_dpi_list(reply.params.get(1..).unwrap_or_default())
    }

    /// Read the current (and default, if reported) DPI for `sensor_index` (`0x2201` function 2).
    pub fn get_dpi(&self, device_index: u8, sensor_index: u8) -> Result<SensorDpi, HidppError> {
        let feat_idx = self.require_feature(device_index, FEATURE_ADJUSTABLE_DPI)?;
        self.get_dpi_at(device_index, feat_idx, sensor_index)
    }

    /// Read the current DPI for `sensor_index` using a pre-resolved feature index.
    pub fn get_dpi_at(
        &self,
        device_index: u8,
        feature_index: u8,
        sensor_index: u8,
    ) -> Result<SensorDpi, HidppError> {
        let reply = self.request(device_index, feature_index, 2, &[sensor_index])?;
        if reply.params.len() < 3 {
            return Err(HidppError::InvalidResponse(
                "AdjustableDPI::getSensorDpi reply too short".to_owned(),
            ));
        }
        let dpi = u16::from_be_bytes([reply.params[1], reply.params[2]]);
        let default_raw = if reply.params.len() >= 5 {
            u16::from_be_bytes([reply.params[3], reply.params[4]])
        } else {
            0
        };
        Ok(SensorDpi {
            sensor_index: reply.params[0],
            dpi,
            default_dpi: (default_raw != 0).then_some(default_raw),
        })
    }

    /// Set the active DPI for `sensor_index` (`0x2201` function 3).
    pub fn set_dpi(&self, device_index: u8, sensor_index: u8, dpi: u16) -> Result<(), HidppError> {
        let feat_idx = self.require_feature(device_index, FEATURE_ADJUSTABLE_DPI)?;
        self.set_dpi_at(device_index, feat_idx, sensor_index, dpi)
    }

    /// Set the active DPI for `sensor_index` using a pre-resolved feature index.
    pub fn set_dpi_at(
        &self,
        device_index: u8,
        feature_index: u8,
        sensor_index: u8,
        dpi: u16,
    ) -> Result<(), HidppError> {
        let [hi, lo] = dpi.to_be_bytes();
        let _ = self.request(device_index, feature_index, 3, &[sensor_index, hi, lo])?;
        Ok(())
    }

    /// Query the supported polling intervals in milliseconds (`0x8060` function 0).
    pub fn get_report_rate_list(&self, device_index: u8) -> Result<Vec<u8>, HidppError> {
        let feat_idx = self.require_feature(device_index, FEATURE_REPORT_RATE)?;
        self.get_report_rate_list_at(device_index, feat_idx)
    }

    /// Query the supported polling intervals using a pre-resolved feature index.
    pub fn get_report_rate_list_at(
        &self,
        device_index: u8,
        feature_index: u8,
    ) -> Result<Vec<u8>, HidppError> {
        let reply = self.request(device_index, feature_index, 0, &[])?;
        let mask = reply.params.first().copied().ok_or_else(|| {
            HidppError::InvalidResponse("ReportRate::getReportRateList reply empty".to_owned())
        })?;
        Ok(decode_report_rate_list(mask))
    }

    /// Read the current polling interval in milliseconds (`0x8060` function 1).
    pub fn get_report_rate(&self, device_index: u8) -> Result<u8, HidppError> {
        let feat_idx = self.require_feature(device_index, FEATURE_REPORT_RATE)?;
        self.get_report_rate_at(device_index, feat_idx)
    }

    /// Read the current polling interval using a pre-resolved feature index.
    pub fn get_report_rate_at(
        &self,
        device_index: u8,
        feature_index: u8,
    ) -> Result<u8, HidppError> {
        let reply = self.request(device_index, feature_index, 1, &[])?;
        reply.params.first().copied().ok_or_else(|| {
            HidppError::InvalidResponse("ReportRate::getReportRate reply empty".to_owned())
        })
    }

    /// Set the polling interval in milliseconds (`0x8060` function 2).
    pub fn set_report_rate(&self, device_index: u8, interval_ms: u8) -> Result<(), HidppError> {
        let feat_idx = self.require_feature(device_index, FEATURE_REPORT_RATE)?;
        self.set_report_rate_at(device_index, feat_idx, interval_ms)
    }

    /// Set the polling interval using a pre-resolved feature index.
    pub fn set_report_rate_at(
        &self,
        device_index: u8,
        feature_index: u8,
        interval_ms: u8,
    ) -> Result<(), HidppError> {
        let _ = self.request(device_index, feature_index, 2, &[interval_ms])?;
        Ok(())
    }

    fn require_feature(&self, device_index: u8, feature_id: u16) -> Result<u8, HidppError> {
        self.get_feature(device_index, feature_id)?
            .ok_or(HidppError::FeatureNotSupported(feature_id))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    struct FakeTransport {
        writes: RefCell<Vec<Vec<u8>>>,
        reads: RefCell<VecDeque<Vec<u8>>>,
    }

    impl FakeTransport {
        fn with_reads(reads: Vec<Vec<u8>>) -> Self {
            Self {
                writes: RefCell::new(Vec::new()),
                reads: RefCell::new(reads.into()),
            }
        }
    }

    impl Transport for FakeTransport {
        fn write(&self, data: &[u8]) -> Result<(), HidppError> {
            self.writes.borrow_mut().push(data.to_vec());
            Ok(())
        }

        fn read_timeout(&self, buf: &mut [u8], _ms: i32) -> Result<usize, HidppError> {
            match self.reads.borrow_mut().pop_front() {
                Some(pkt) => {
                    let len = pkt.len().min(buf.len());
                    buf[..len].copy_from_slice(&pkt[..len]);
                    Ok(len)
                }
                None => Ok(0),
            }
        }
    }

    #[test]
    fn encode_decode_short_and_long_roundtrip() {
        let short = encode_short(0x01, 0x00, 1, SW_ID, &[0x00, 0x00, 0xAA]).unwrap();
        assert_eq!(short, [0x10, 0x01, 0x00, 0x1B, 0x00, 0x00, 0xAA]);

        let decoded = decode(&short).unwrap();
        assert_eq!(
            decoded,
            DecodedPacket::Message(Message {
                report_id: REPORT_ID_SHORT,
                device_index: 0x01,
                feature_index: 0x00,
                function: 1,
                sw_id: SW_ID,
                params: vec![0x00, 0x00, 0xAA],
            })
        );

        let long = encode_long(0xFF, 0x05, 3, SW_ID, &[0x00, 0x03, 0x20]).unwrap();
        assert_eq!(long.len(), LONG_LEN);
        assert_eq!(long[0], REPORT_ID_LONG);
        assert_eq!(long[1], 0xFF);
        assert_eq!(long[2], 0x05);
        assert_eq!(long[3], (3 << 4) | SW_ID);
        assert_eq!(&long[4..7], &[0x00, 0x03, 0x20]);
        assert!(long[7..].iter().all(|&b| b == 0));

        let DecodedPacket::Message(msg) = decode(&long).unwrap() else {
            panic!("expected normal long message");
        };
        assert_eq!(encode(&msg).unwrap(), long.to_vec());
    }

    #[test]
    fn encode_rejects_invalid_fields() {
        assert!(encode_short(1, 0, 16, SW_ID, &[]).is_err());
        assert!(encode_short(1, 0, 0, 16, &[]).is_err());
        assert!(encode_short(1, 0, 0, SW_ID, &[1, 2, 3, 4]).is_err());
        assert!(encode_long(1, 0, 0, SW_ID, &[0u8; 17]).is_err());
    }

    #[test]
    fn decodes_hidpp20_and_hidpp10_errors() {
        let mut err20 = [0u8; LONG_LEN];
        err20[0] = REPORT_ID_LONG;
        err20[1] = 0x02;
        err20[2] = HIDPP20_ERROR_TAG;
        err20[3] = 0x07; // feature_index
        err20[4] = (3 << 4) | SW_ID;
        err20[5] = 0x03; // OutOfRange

        assert_eq!(
            decode(&err20).unwrap(),
            DecodedPacket::Hidpp20Error(Hidpp20ErrorReply {
                device_index: 0x02,
                feature_index: 0x07,
                function: 3,
                sw_id: SW_ID,
                code: Hidpp20ErrorCode::OutOfRange,
            })
        );

        let err10 = [
            REPORT_ID_SHORT,
            0x04,
            HIDPP10_ERROR_TAG,
            0x00,
            0x1B,
            0x09,
            0x00,
        ];
        assert_eq!(
            decode(&err10).unwrap(),
            DecodedPacket::Hidpp10Error(Hidpp10ErrorReply {
                device_index: 0x04,
                sub_id: 0x00,
                address: 0x1B,
                code: Hidpp10ErrorCode::UnknownDevice,
            })
        );
    }

    #[test]
    fn dpi_list_skips_the_sensor_index_byte() {
        // Captured shape from a LIGHTSPEED mouse: IRoot says 0x2201 is at index 0x07, then
        // getSensorDpiList replies [sensor 0, 100, 0xE000|50, 25600, end].
        let root_reply = encode_long(0x01, 0x00, 0, SW_ID, &[0x07, 0x00, 0x02])
            .unwrap()
            .to_vec();
        let list_reply = encode_long(
            0x01,
            0x07,
            1,
            SW_ID,
            &[0x00, 0x00, 0x64, 0xE0, 0x32, 0x64, 0x00, 0x00, 0x00],
        )
        .unwrap()
        .to_vec();
        let client = Client::new(FakeTransport::with_reads(vec![root_reply, list_reply]));

        let list = client.get_dpi_list(0x01, 0).unwrap();
        assert_eq!(
            list.entries,
            vec![DpiEntry::Range {
                min: 100,
                max: 25600,
                step: 50
            }]
        );
        assert!(list.contains(1600));
    }

    #[test]
    fn skips_unrelated_ghub_traffic_and_notifications() {
        // Unrelated non-HID++ report
        let unrelated_report = vec![0x02, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF];
        // Notification from same device (sw_id == 0)
        let notification = encode_long(0x01, 0x04, 0, 0x00, &[0x55]).unwrap().to_vec();
        // G HUB traffic with a different sw_id (0x04) on same device & feature
        let ghub_reply = encode_long(0x01, 0x00, 0, 0x04, &[0x09]).unwrap().to_vec();
        // Reply for another device index (0x02) with our sw_id
        let other_device = encode_long(0x02, 0x00, 0, SW_ID, &[0x08]).unwrap().to_vec();
        // Unrelated HID++ 2.0 error belonging to G HUB (sw_id 0x04)
        let mut ghub_err = [0u8; LONG_LEN];
        ghub_err[0] = REPORT_ID_LONG;
        ghub_err[1] = 0x01;
        ghub_err[2] = HIDPP20_ERROR_TAG;
        ghub_err[3] = 0x00;
        ghub_err[4] = 0x04;
        ghub_err[5] = 0x02;
        // Our actual matching reply: feature 0x2201 is at index 0x06
        let matching = encode_long(0x01, 0x00, 0, SW_ID, &[0x06, 0x00, 0x01])
            .unwrap()
            .to_vec();

        let transport = FakeTransport::with_reads(vec![
            unrelated_report,
            notification,
            ghub_reply,
            other_device,
            ghub_err.to_vec(),
            matching,
        ]);
        let client = Client::new(transport);

        let idx = client.get_feature(0x01, FEATURE_ADJUSTABLE_DPI).unwrap();
        assert_eq!(idx, Some(0x06));

        let sent = client.transport().writes.borrow();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0][0], REPORT_ID_LONG);
        assert_eq!(sent[0][1], 0x01);
        assert_eq!(sent[0][2], 0x00);
        assert_eq!(sent[0][3], SW_ID);
        assert_eq!(&sent[0][4..6], &FEATURE_ADJUSTABLE_DPI.to_be_bytes());
    }

    #[test]
    fn ping_handles_v2_v1_unknown_and_timeout() {
        let ok_reply = encode_long(1, 0, 1, SW_ID, &[4, 5, 0xAA]).unwrap().to_vec();
        let unknown_dev = [
            REPORT_ID_SHORT,
            2,
            HIDPP10_ERROR_TAG,
            0,
            (1 << 4) | SW_ID,
            0x09,
            0,
        ]
        .to_vec();
        let v1_reply = [
            REPORT_ID_SHORT,
            3,
            HIDPP10_ERROR_TAG,
            0,
            (1 << 4) | SW_ID,
            0x02,
            0,
        ]
        .to_vec();

        let transport = FakeTransport::with_reads(vec![ok_reply, unknown_dev, v1_reply]);
        let client = Client::new(transport);

        assert_eq!(
            client.ping(1).unwrap(),
            Some(ProtocolVersion { major: 4, minor: 5 })
        );
        assert_eq!(client.ping(2).unwrap(), None);
        assert_eq!(
            client.ping(3).unwrap(),
            Some(ProtocolVersion { major: 1, minor: 0 })
        );
        // Queue is now empty => read_timeout returns 0 => None
        assert_eq!(client.ping(4).unwrap(), None);
    }

    #[test]
    fn list_features_enumerates_feature_set() {
        let reads = vec![
            // get_feature(IFeatureSet) -> index 1
            encode_long(1, 0, 0, SW_ID, &[0x01, 0x00, 0x01])
                .unwrap()
                .to_vec(),
            // IFeatureSet::getCount -> 2 features after IRoot
            encode_long(1, 1, 0, SW_ID, &[0x02]).unwrap().to_vec(),
            // index 1 -> IFeatureSet (0x0001)
            encode_long(1, 1, 1, SW_ID, &[0x00, 0x01, 0x00, 0x01])
                .unwrap()
                .to_vec(),
            // index 2 -> AdjustableDPI (0x2201)
            encode_long(1, 1, 1, SW_ID, &[0x22, 0x01, 0x00, 0x02])
                .unwrap()
                .to_vec(),
        ];
        let client = Client::new(FakeTransport::with_reads(reads));
        let features = client.list_features(1).unwrap();

        assert_eq!(features.len(), 3);
        assert_eq!(features[0].id, FEATURE_IROOT);
        assert_eq!(features[0].name.as_deref(), Some("IRoot"));
        assert_eq!(features[1].id, FEATURE_IFEATURE_SET);
        assert_eq!(features[2].id, FEATURE_ADJUSTABLE_DPI);
        assert_eq!(features[2].name.as_deref(), Some("AdjustableDPI"));
        assert_eq!(features[2].version, 2);
    }

    #[test]
    fn decodes_dpi_list_discrete_and_range() {
        // Range: 100..=25600 step 50 -> [100, 0xE000 | 50, 25600, 0]
        let mut range_bytes = Vec::new();
        for w in [100u16, 0xE000 | 50, 25600, 0] {
            range_bytes.extend_from_slice(&w.to_be_bytes());
        }
        let list = decode_dpi_list(&range_bytes).unwrap();
        assert_eq!(
            list.entries,
            vec![DpiEntry::Range {
                min: 100,
                max: 25600,
                step: 50,
            }]
        );
        assert!(list.contains(100));
        assert!(list.contains(800));
        assert!(list.contains(25600));
        assert!(!list.contains(50));
        assert!(!list.contains(825));
        assert!(!list.contains(25650));

        // Discrete values: [400, 800, 1600, 3200, 0]
        let mut discrete_bytes = Vec::new();
        for w in [400u16, 800, 1600, 3200, 0, 9999] {
            discrete_bytes.extend_from_slice(&w.to_be_bytes());
        }
        let discrete = decode_dpi_list(&discrete_bytes).unwrap();
        assert_eq!(
            discrete.entries,
            vec![
                DpiEntry::Value { dpi: 400 },
                DpiEntry::Value { dpi: 800 },
                DpiEntry::Value { dpi: 1600 },
                DpiEntry::Value { dpi: 3200 },
            ]
        );
        assert!(discrete.contains(1600));
        assert!(!discrete.contains(1200));
        assert!(!discrete.contains(9999));

        // Mixed discrete + range + chained range
        let mut mixed_bytes = Vec::new();
        for w in [200u16, 400, 0xE000 | 50, 1000, 0xE000 | 100, 2000, 0] {
            mixed_bytes.extend_from_slice(&w.to_be_bytes());
        }
        let mixed = decode_dpi_list(&mixed_bytes).unwrap();
        assert_eq!(
            mixed.entries,
            vec![
                DpiEntry::Value { dpi: 200 },
                DpiEntry::Range {
                    min: 400,
                    max: 1000,
                    step: 50,
                },
                DpiEntry::Range {
                    min: 1000,
                    max: 2000,
                    step: 100,
                },
            ]
        );
        assert!(mixed.contains(200));
        assert!(mixed.contains(450));
        assert!(mixed.contains(1500));
        assert!(!mixed.contains(1050));

        // Invalid range markers
        let bad_leading = [0xE0, 0x32, 0x03, 0x20];
        assert!(decode_dpi_list(&bad_leading).is_err());
        let bad_step_zero = [0x00, 0x64, 0xE0, 0x00, 0x03, 0x20];
        assert!(decode_dpi_list(&bad_step_zero).is_err());
        let bad_no_max = [0x00, 0x64, 0xE0, 0x32, 0x00, 0x00];
        assert!(decode_dpi_list(&bad_no_max).is_err());
    }

    #[test]
    fn decodes_report_rate_bitmask() {
        // Bits 0, 1, 3, 7 => 1ms (1000Hz), 2ms (500Hz), 4ms (250Hz), 8ms (125Hz)
        assert_eq!(decode_report_rate_list(0x8B), vec![1, 2, 4, 8]);
        assert_eq!(decode_report_rate_list(0xFF), vec![1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(decode_report_rate_list(0x00), Vec::<u8>::new());
    }

    #[test]
    fn finds_windows_long_collection_over_short() {
        let make = |usage_page: u16, usage: u16, path: &str| HidDeviceInfo {
            path: path.to_owned(),
            vendor_id: 0x046D,
            product_id: 0xC547,
            usage_page,
            usage,
            interface_number: 2,
            release_number: 0x0100,
            manufacturer: Some("Logitech".to_owned()),
            product: Some("USB Receiver".to_owned()),
            serial_present: false,
            bus: "usb".to_owned(),
        };

        let devices = vec![
            make(0x0001, 0x0002, "mouse"),
            make(0xFF00, 0x0001, "short"),
            make(0xFF00, 0x0002, "long"),
        ];

        let found = find_long_collection(&devices, 0x046D, 0xC547).unwrap();
        assert_eq!(found.path, "long");

        // Never pick the short-only collection when long is absent.
        let short_only = vec![make(0xFF00, 0x0001, "short")];
        assert!(find_long_collection(&short_only, 0x046D, 0xC547).is_none());
    }

    #[test]
    fn known_feature_table_has_expected_entries() {
        assert_eq!(known_feature_name(0x0000), Some("IRoot"));
        assert_eq!(known_feature_name(0x0001), Some("IFeatureSet"));
        assert_eq!(known_feature_name(0x0003), Some("DeviceFwVersion"));
        assert_eq!(known_feature_name(0x0005), Some("DeviceName"));
        assert_eq!(known_feature_name(0x1000), Some("BatteryStatus"));
        assert_eq!(known_feature_name(0x1004), Some("UnifiedBattery"));
        assert_eq!(known_feature_name(0x2201), Some("AdjustableDPI"));
        assert_eq!(known_feature_name(0x8060), Some("ReportRate"));
        assert_eq!(known_feature_name(0x8061), Some("ExtendedReportRate"));
        assert_eq!(known_feature_name(0x8100), Some("OnboardProfiles"));
        assert_eq!(known_feature_name(0x8070), Some("ColorLedEffects"));
        assert_eq!(known_feature_name(0x1B04), Some("ReprogControlsV4"));
        assert_eq!(known_feature_name(0x00C2), Some("DFUControl"));
        assert_eq!(known_feature_name(0xBEEF), None);
    }

    #[test]
    fn recording_transport_groups_frames_by_step() {
        let root_reply = encode_long(1, 0, 0, SW_ID, &[0x07, 0x00, 0x02])
            .unwrap()
            .to_vec();
        let dpi_reply = encode_long(1, 7, 2, SW_ID, &[0x00, 0x03, 0x20])
            .unwrap()
            .to_vec();

        let recorder = RecordingTransport::new(FakeTransport::with_reads(vec![
            root_reply.clone(),
            dpi_reply.clone(),
        ]));
        let client = Client::new(recorder);

        client.transport().begin_step("session");
        let feat = client
            .get_feature(1, FEATURE_ADJUSTABLE_DPI)
            .unwrap()
            .unwrap();
        assert_eq!(feat, 7);

        client.transport().begin_step("read dpi");
        let reading = client.get_dpi_at(1, feat, 0).unwrap();
        assert_eq!(reading.dpi, 800);

        let steps = client.transport().steps();
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].action, "session");
        assert_eq!(steps[0].frames.len(), 2);
        assert!(steps[0].frames[0].is_out);
        assert!(!steps[0].frames[1].is_out);
        assert_eq!(steps[0].frames[1].data, root_reply);

        assert_eq!(steps[1].action, "read dpi");
        assert_eq!(steps[1].frames.len(), 2);
        assert!(steps[1].frames[0].is_out);
        assert!(!steps[1].frames[1].is_out);
        assert_eq!(steps[1].frames[1].data, dpi_reply);
    }
}
