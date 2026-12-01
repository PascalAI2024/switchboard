//! Serde data model for device module v0 JSON files.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::ModuleError;
use super::checksum::ChecksumSpec;
use crate::hid::HidDeviceInfo;

/// Highest `schema_version` supported by this engine build.
pub const SUPPORTED_SCHEMA_VERSION: u32 = 0;

/// Default per-exchange receive timeout in milliseconds when omitted from `transport`.
pub const DEFAULT_TIMEOUT_MS: u32 = 1000;

/// Serde helper for `u16` fields formatted as `"0xXXXX"` hex strings (also accepts
/// integer literals when deserializing non-strict inputs such as captures).
pub mod hex_u16 {
    use std::fmt;

    use serde::de::{self, Visitor};
    use serde::{Deserializer, Serializer};

    pub fn serialize<S>(value: &u16, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&format!("0x{value:04X}"))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<u16, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct HexU16Visitor;

        impl Visitor<'_> for HexU16Visitor {
            type Value = u16;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a 16-bit hex string like \"0x046D\" or a u16 integer")
            }

            fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                u16::try_from(v).map_err(|_| E::custom(format!("u16 out of range: {v}")))
            }

            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                parse_hex_u16(v).map_err(E::custom)
            }
        }

        deserializer.deserialize_any(HexU16Visitor)
    }

    pub(crate) fn parse_hex_u16(s: &str) -> Result<u16, String> {
        let trimmed = s.trim();
        let hex = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
            .ok_or_else(|| format!("expected 0x-prefixed 16-bit hex string, got '{s}'"))?;
        if hex.is_empty() || hex.len() > 4 {
            return Err(format!(
                "expected 1..=4 hex digits in 16-bit hex string, got '{s}'"
            ));
        }
        u16::from_str_radix(hex, 16)
            .map_err(|err| format!("invalid 16-bit hex string '{s}': {err}"))
    }
}

/// Serde helper for `Option<u16>` fields formatted as `"0xXXXX"` hex strings.
pub mod opt_hex_u16 {
    use serde::{Deserialize, Deserializer, Serializer};

    #[derive(Deserialize)]
    struct Wrapper(#[serde(with = "super::hex_u16")] u16);

    pub fn serialize<S>(value: &Option<u16>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            Some(v) => super::hex_u16::serialize(v, serializer),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<u16>, D::Error>
    where
        D: Deserializer<'de>,
    {
        Option::<Wrapper>::deserialize(deserializer).map(|opt| opt.map(|w| w.0))
    }
}

/// Wire integer encoding for template placeholders and reply parsers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ValueType {
    U8,
    U16be,
    U16le,
    U32be,
    U32le,
}

impl ValueType {
    /// Parse a type suffix from a template placeholder (`u8`, `u16be`, `u16le`, `u32be`, `u32le`).
    pub fn parse_name(name: &str) -> Option<Self> {
        match name {
            "u8" => Some(Self::U8),
            "u16be" => Some(Self::U16be),
            "u16le" => Some(Self::U16le),
            "u32be" => Some(Self::U32be),
            "u32le" => Some(Self::U32le),
            _ => None,
        }
    }

    /// Number of wire bytes produced or consumed by this type.
    pub fn byte_len(self) -> usize {
        match self {
            Self::U8 => 1,
            Self::U16be | Self::U16le => 2,
            Self::U32be | Self::U32le => 4,
        }
    }

    /// Encode `value` into `out`, checking that it fits within the unsigned type range.
    pub fn encode(self, value: i64, out: &mut Vec<u8>) -> Result<(), ModuleError> {
        match self {
            Self::U8 => {
                let v = u8::try_from(value).map_err(|_| ModuleError::ValueEncoding {
                    value,
                    value_type: self,
                })?;
                out.push(v);
            }
            Self::U16be => {
                let v = u16::try_from(value).map_err(|_| ModuleError::ValueEncoding {
                    value,
                    value_type: self,
                })?;
                out.extend_from_slice(&v.to_be_bytes());
            }
            Self::U16le => {
                let v = u16::try_from(value).map_err(|_| ModuleError::ValueEncoding {
                    value,
                    value_type: self,
                })?;
                out.extend_from_slice(&v.to_le_bytes());
            }
            Self::U32be => {
                let v = u32::try_from(value).map_err(|_| ModuleError::ValueEncoding {
                    value,
                    value_type: self,
                })?;
                out.extend_from_slice(&v.to_be_bytes());
            }
            Self::U32le => {
                let v = u32::try_from(value).map_err(|_| ModuleError::ValueEncoding {
                    value,
                    value_type: self,
                })?;
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        Ok(())
    }

    /// Decode an integer from the start of `bytes` (must be at least [`Self::byte_len`] bytes).
    pub fn decode(self, bytes: &[u8]) -> Result<i64, ModuleError> {
        let need = self.byte_len();
        if bytes.len() < need {
            return Err(ModuleError::ParseReply(format!(
                "expected at least {need} bytes for {self:?}, got {}",
                bytes.len()
            )));
        }
        let val = match self {
            Self::U8 => i64::from(bytes[0]),
            Self::U16be => i64::from(u16::from_be_bytes([bytes[0], bytes[1]])),
            Self::U16le => i64::from(u16::from_le_bytes([bytes[0], bytes[1]])),
            Self::U32be => i64::from(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
            Self::U32le => i64::from(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
        };
        Ok(val)
    }
}

/// HID report channel passed to [`super::IoTransport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReportType {
    Input,
    Output,
    Feature,
}

/// Report channel used when sending requests (`output` or `feature`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SendReportType {
    Output,
    Feature,
}

impl From<SendReportType> for ReportType {
    fn from(value: SendReportType) -> Self {
        match value {
            SendReportType::Output => Self::Output,
            SendReportType::Feature => Self::Feature,
        }
    }
}

/// Report channel used when receiving replies (`input` or `feature`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReceiveReportType {
    Input,
    Feature,
}

impl From<ReceiveReportType> for ReportType {
    fn from(value: ReceiveReportType) -> Self {
        match value {
            ReceiveReportType::Input => Self::Input,
            ReceiveReportType::Feature => Self::Feature,
        }
    }
}

/// Top-level device module document (schema v0).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Module {
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    #[serde(rename = "match")]
    pub match_spec: MatchSpec,
    pub transport: TransportSpec,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub constants: BTreeMap<String, i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub session: Vec<SessionStep>,
    pub capabilities: BTreeMap<String, CapabilitySpec>,
    #[serde(default)]
    pub quirks: QuirksSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<ProvenanceSpec>,
}

impl Module {
    /// Returns `true` if `device` satisfies all fields declared in `self.match_spec`.
    pub fn matches_device(&self, device: &HidDeviceInfo) -> bool {
        self.match_spec.matches(device)
    }
}

/// Device/interface matcher declared in a module's `match` block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchSpec {
    #[serde(with = "hex_u16")]
    pub vendor_id: u16,
    #[serde(with = "hex_u16")]
    pub product_id: u16,
    #[serde(
        default,
        with = "opt_hex_u16",
        skip_serializing_if = "Option::is_none"
    )]
    pub usage_page: Option<u16>,
    #[serde(
        default,
        with = "opt_hex_u16",
        skip_serializing_if = "Option::is_none"
    )]
    pub usage: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<i32>,
    #[serde(
        default,
        with = "opt_hex_u16",
        skip_serializing_if = "Option::is_none"
    )]
    pub release_number: Option<u16>,
}

impl MatchSpec {
    /// Returns `true` if `device` satisfies every non-None constraint in this matcher.
    pub fn matches(&self, device: &HidDeviceInfo) -> bool {
        device.vendor_id == self.vendor_id
            && device.product_id == self.product_id
            && self
                .usage_page
                .is_none_or(|usage_page| device.usage_page == usage_page)
            && self.usage.is_none_or(|usage| device.usage == usage)
            && self
                .interface
                .is_none_or(|iface| device.interface_number == iface)
            && self
                .release_number
                .is_none_or(|rel| device.release_number == rel)
    }
}

/// Wire framing and error-detection settings for a module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransportSpec {
    pub send: SendReportType,
    pub receive: ReceiveReportType,
    pub report_length: usize,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn default_timeout_ms() -> u32 {
    DEFAULT_TIMEOUT_MS
}

/// One step in the module's ordered `session` initialization sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionStep {
    pub id: String,
    pub send: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum: Option<ChecksumSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<CaptureSpec>,
}

/// Extraction rule for capturing a session variable from a session reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureSpec {
    pub offset: usize,
    #[serde(rename = "type")]
    pub value_type: ValueType,
}

/// Mapping mode for parsed read replies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ParseMap {
    /// Translate the parsed wire integer back to its logical capability value.
    Wire,
}

/// Extraction rule for decoding a capability value from a read reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParseSpec {
    pub offset: usize,
    #[serde(rename = "type")]
    pub value_type: ValueType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<ParseMap>,
}

/// Declarative read exchange for a capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadOp {
    pub send: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum: Option<ChecksumSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<String>,
    pub parse: ParseSpec,
}

/// Declarative write exchange for a capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteOp {
    pub send: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum: Option<ChecksumSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<String>,
}

/// One discrete entry in an `enum` capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnumValue {
    pub value: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl EnumValue {
    /// Effective wire integer for this enum option (`wire` if set, otherwise `value`).
    pub fn wire_value(&self) -> i64 {
        self.wire.unwrap_or(self.value)
    }
}

fn default_step() -> i64 {
    1
}

/// Declarative capability definition (`range`, `enum`, or `toggle`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum CapabilitySpec {
    Range {
        min: i64,
        max: i64,
        #[serde(default = "default_step")]
        step: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        read: Option<ReadOp>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        write: Option<WriteOp>,
    },
    Enum {
        values: Vec<EnumValue>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        read: Option<ReadOp>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        write: Option<WriteOp>,
    },
    Toggle {
        on: i64,
        off: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        read: Option<ReadOp>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        write: Option<WriteOp>,
    },
}

impl CapabilitySpec {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Range { .. } => "range",
            Self::Enum { .. } => "enum",
            Self::Toggle { .. } => "toggle",
        }
    }

    pub fn unit(&self) -> Option<&str> {
        match self {
            Self::Range { unit, .. } | Self::Enum { unit, .. } | Self::Toggle { unit, .. } => {
                unit.as_deref()
            }
        }
    }

    pub fn label(&self) -> Option<&str> {
        match self {
            Self::Range { label, .. } | Self::Enum { label, .. } | Self::Toggle { label, .. } => {
                label.as_deref()
            }
        }
    }

    pub fn read_op(&self) -> Option<&ReadOp> {
        match self {
            Self::Range { read, .. } | Self::Enum { read, .. } | Self::Toggle { read, .. } => {
                read.as_ref()
            }
        }
    }

    pub fn write_op(&self) -> Option<&WriteOp> {
        match self {
            Self::Range { write, .. } | Self::Enum { write, .. } | Self::Toggle { write, .. } => {
                write.as_ref()
            }
        }
    }

    /// Returns `true` if this capability kind defines a logical-to-wire value mapping.
    pub fn supports_wire_map(&self) -> bool {
        matches!(self, Self::Enum { .. } | Self::Toggle { .. })
    }

    /// Validate that a logical `value` is legal for this capability before sending anything.
    pub fn validate_value(&self, cap_name: &str, value: i64) -> Result<(), ModuleError> {
        match self {
            Self::Range { min, max, step, .. } => {
                if *step <= 0 {
                    return Err(ModuleError::InvalidValue {
                        capability: cap_name.to_owned(),
                        value,
                        reason: format!("invalid step {step}"),
                    });
                }
                if value < *min || value > *max {
                    return Err(ModuleError::InvalidValue {
                        capability: cap_name.to_owned(),
                        value,
                        reason: format!("must be within {min}..={max}"),
                    });
                }
                let delta = value.abs_diff(*min);
                if !delta.is_multiple_of(*step as u64) {
                    return Err(ModuleError::InvalidValue {
                        capability: cap_name.to_owned(),
                        value,
                        reason: format!("must align with step {step} from min {min}"),
                    });
                }
                Ok(())
            }
            Self::Enum { values, .. } => {
                if values.iter().any(|entry| entry.value == value) {
                    Ok(())
                } else {
                    let allowed: Vec<String> =
                        values.iter().map(|e| e.value.to_string()).collect();
                    Err(ModuleError::InvalidValue {
                        capability: cap_name.to_owned(),
                        value,
                        reason: format!("expected one of [{}]", allowed.join(", ")),
                    })
                }
            }
            Self::Toggle { .. } => {
                if value == 0 || value == 1 {
                    Ok(())
                } else {
                    Err(ModuleError::InvalidValue {
                        capability: cap_name.to_owned(),
                        value,
                        reason: "toggle value must be 0 (off) or 1 (on)".to_owned(),
                    })
                }
            }
        }
    }

    /// Map a validated logical value to its wire representation.
    pub fn logical_to_wire(&self, cap_name: &str, value: i64) -> Result<i64, ModuleError> {
        self.validate_value(cap_name, value)?;
        match self {
            Self::Range { .. } => Ok(value),
            Self::Enum { values, .. } => values
                .iter()
                .find(|entry| entry.value == value)
                .map(EnumValue::wire_value)
                .ok_or_else(|| ModuleError::InvalidValue {
                    capability: cap_name.to_owned(),
                    value,
                    reason: "value not found in enum table".to_owned(),
                }),
            Self::Toggle { on, off, .. } => Ok(if value == 1 { *on } else { *off }),
        }
    }

    /// Map a wire integer back to its logical capability value.
    pub fn wire_to_logical(&self, cap_name: &str, wire: i64) -> Result<i64, ModuleError> {
        match self {
            Self::Range { .. } => Ok(wire),
            Self::Enum { values, .. } => values
                .iter()
                .find(|entry| entry.wire_value() == wire)
                .map(|entry| entry.value)
                .ok_or_else(|| ModuleError::UnexpectedWireValue {
                    capability: cap_name.to_owned(),
                    wire,
                }),
            Self::Toggle { on, off, .. } => {
                if wire == *on {
                    Ok(1)
                } else if wire == *off {
                    Ok(0)
                } else {
                    Err(ModuleError::UnexpectedWireValue {
                        capability: cap_name.to_owned(),
                        wire,
                    })
                }
            }
        }
    }
}

/// Optional timing/protocol quirks for a device.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuirksSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settle_ms: Option<u64>,
}

/// Verification status of a module's provenance record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VerificationLevel {
    Replay,
    OnDevice,
    Unverified,
}

/// Capture and verification provenance metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProvenanceSpec {
    pub captured_with: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<String>,
    pub verified: VerificationLevel,
}
