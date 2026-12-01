//! Declarative device module v0 loader, validator, engine, registry, and replay.
//!
//! Modules express device settings protocols as pure JSON data (ADR-004). The
//! [`Engine`] interprets a validated [`Module`] over any [`IoTransport`], keeping
//! hardware I/O isolated behind a small testable trait.

pub mod checksum;
pub mod replay;
pub mod schema;
pub mod template;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crate::hid::{HidDeviceInfo, HidHandle};

pub use checksum::{ChecksumAlgo, ChecksumSpec};
pub use replay::{
    Capture, CaptureDevice, CaptureFrame, CaptureStep, FrameDir, ReplayMismatch, ReplayReport,
};
pub use schema::{
    CapabilitySpec, CaptureSpec, DEFAULT_TIMEOUT_MS, EnumValue, MatchSpec, Module, ParseMap,
    ParseSpec, ProvenanceSpec, QuirksSpec, ReadOp, ReceiveReportType, ReportType,
    SUPPORTED_SCHEMA_VERSION, SendReportType, SessionStep, TransportSpec, ValueType,
    VerificationLevel, WriteOp,
};
pub use template::{matches_expect, parse_reply_value, render, render_expect, render_with_wire};

/// Errors produced while loading, validating, rendering, or executing a device module.
#[derive(Debug, thiserror::Error)]
pub enum ModuleError {
    #[error("failed to parse module JSON: {0}")]
    Json(String),

    #[error("unsupported schema_version {found} (max supported: {max_supported})")]
    UnsupportedSchemaVersion { found: u32, max_supported: u32 },

    #[error("module validation failed: {0}")]
    Validation(String),

    #[error("invalid template: {0}")]
    Template(String),

    #[error("unknown template variable '{0}'")]
    UnknownVariable(String),

    #[error("value {value} does not fit into {value_type:?}")]
    ValueEncoding { value: i64, value_type: ValueType },

    #[error("unknown capability '{0}'")]
    UnknownCapability(String),

    #[error("capability '{0}' does not support write")]
    ReadOnlyCapability(String),

    #[error("invalid value {value} for capability '{capability}': {reason}")]
    InvalidValue {
        capability: String,
        value: i64,
        reason: String,
    },

    #[error("unexpected wire value {wire} while reading capability '{capability}'")]
    UnexpectedWireValue { capability: String, wire: i64 },

    #[error("failed to parse device reply: {0}")]
    ParseReply(String),

    #[error("device reported error frame: {}", replay::format_hex(frame))]
    DeviceError { frame: Vec<u8> },

    #[error("timed out after {timeout_ms} ms waiting for matching device reply")]
    Timeout { timeout_ms: u32 },

    #[error("module transport error: {0}")]
    Transport(String),

    #[error("I/O error: {0}")]
    Io(String),
}

/// Parse and strictly validate a device module JSON string.
///
/// Rejects unsupported `schema_version`, unknown placeholder names, invalid
/// template syntax, illegal wildcards, out-of-bounds offsets/checksums, and
/// contradictory capability ranges at load time.
pub fn load(json: &str) -> Result<Module, ModuleError> {
    let module: Module =
        serde_json::from_str(json).map_err(|err| ModuleError::Json(err.to_string()))?;
    validate(&module)?;
    Ok(module)
}

/// Read, parse, and validate a device module JSON file from disk.
pub fn load_file(path: impl AsRef<Path>) -> Result<Module, ModuleError> {
    let path = path.as_ref();
    let raw = fs::read_to_string(path).map_err(|err| {
        ModuleError::Io(format!("failed to read module '{}': {err}", path.display()))
    })?;
    load(&raw)
}

/// Validate all semantic invariants of a deserialized [`Module`].
pub fn validate(module: &Module) -> Result<(), ModuleError> {
    if module.schema_version > SUPPORTED_SCHEMA_VERSION {
        return Err(ModuleError::UnsupportedSchemaVersion {
            found: module.schema_version,
            max_supported: SUPPORTED_SCHEMA_VERSION,
        });
    }
    if module.id.trim().is_empty() {
        return Err(ModuleError::Validation(
            "module id cannot be empty".to_owned(),
        ));
    }
    if module.name.trim().is_empty() {
        return Err(ModuleError::Validation(
            "module name cannot be empty".to_owned(),
        ));
    }
    if module.transport.report_length == 0 || module.transport.report_length > 4096 {
        return Err(ModuleError::Validation(format!(
            "transport.report_length {} must be in 1..=4096",
            module.transport.report_length
        )));
    }
    if module.transport.timeout_ms == 0 {
        return Err(ModuleError::Validation(
            "transport.timeout_ms must be > 0".to_owned(),
        ));
    }

    let report_len = module.transport.report_length;
    let mut scope: BTreeSet<String> = BTreeSet::new();

    for key in module.constants.keys() {
        if key == "value" {
            return Err(ModuleError::Validation(
                "constant name 'value' is reserved".to_owned(),
            ));
        }
        scope.insert(key.clone());
    }

    if let Some(error_tpl) = &module.transport.error {
        validate_template_in_scope(
            error_tpl,
            true,
            &scope,
            false,
            false,
            report_len,
            "transport.error",
        )?;
    }

    for step in &module.session {
        if step.id.is_empty() || step.id == "value" {
            return Err(ModuleError::Validation(format!(
                "invalid session step id '{}'",
                step.id
            )));
        }
        if scope.contains(&step.id) {
            return Err(ModuleError::Validation(format!(
                "duplicate variable name '{}' in session",
                step.id
            )));
        }

        validate_template_in_scope(
            &step.send,
            false,
            &scope,
            false,
            false,
            report_len,
            &format!("session.{}.send", step.id),
        )?;
        if let Some(cs) = &step.checksum {
            checksum::validate_spec(cs, report_len)?;
        }
        if let Some(expect) = &step.expect {
            validate_template_in_scope(
                expect,
                true,
                &scope,
                false,
                false,
                report_len,
                &format!("session.{}.expect", step.id),
            )?;
        }
        if let Some(cap) = &step.capture {
            validate_offset(
                cap.offset,
                cap.value_type,
                report_len,
                &format!("session.{}.capture", step.id),
            )?;
            scope.insert(step.id.clone());
        }
    }

    if module.capabilities.is_empty() {
        return Err(ModuleError::Validation(
            "module must declare at least one capability".to_owned(),
        ));
    }

    for (cap_name, cap) in &module.capabilities {
        validate_capability(cap_name, cap, &scope, report_len)?;
    }

    Ok(())
}

fn validate_capability(
    cap_name: &str,
    cap: &CapabilitySpec,
    scope: &BTreeSet<String>,
    report_len: usize,
) -> Result<(), ModuleError> {
    if cap.read_op().is_none() && cap.write_op().is_none() {
        return Err(ModuleError::Validation(format!(
            "capability '{cap_name}' must define at least 'read' or 'write'"
        )));
    }

    match cap {
        CapabilitySpec::Range { min, max, step, .. } => {
            if min > max {
                return Err(ModuleError::Validation(format!(
                    "range capability '{cap_name}' has min ({min}) > max ({max})"
                )));
            }
            if *step <= 0 {
                return Err(ModuleError::Validation(format!(
                    "range capability '{cap_name}' step ({step}) must be >= 1"
                )));
            }
        }
        CapabilitySpec::Enum { values, .. } => {
            if values.is_empty() {
                return Err(ModuleError::Validation(format!(
                    "enum capability '{cap_name}' must have at least one value"
                )));
            }
            let mut seen_values = BTreeSet::new();
            let mut seen_wires = BTreeSet::new();
            for entry in values {
                if !seen_values.insert(entry.value) {
                    return Err(ModuleError::Validation(format!(
                        "enum capability '{cap_name}' has duplicate value {}",
                        entry.value
                    )));
                }
                if !seen_wires.insert(entry.wire_value()) {
                    return Err(ModuleError::Validation(format!(
                        "enum capability '{cap_name}' has duplicate wire value {}",
                        entry.wire_value()
                    )));
                }
            }
        }
        CapabilitySpec::Toggle { on, off, .. } => {
            if on == off {
                return Err(ModuleError::Validation(format!(
                    "toggle capability '{cap_name}' must have distinct 'on' and 'off' wire values"
                )));
            }
        }
    }

    if let Some(read) = cap.read_op() {
        validate_template_in_scope(
            &read.send,
            false,
            scope,
            false,
            false,
            report_len,
            &format!("capabilities.{cap_name}.read.send"),
        )?;
        if let Some(cs) = &read.checksum {
            checksum::validate_spec(cs, report_len)?;
        }
        if let Some(expect) = &read.expect {
            validate_template_in_scope(
                expect,
                true,
                scope,
                false,
                false,
                report_len,
                &format!("capabilities.{cap_name}.read.expect"),
            )?;
        }
        validate_offset(
            read.parse.offset,
            read.parse.value_type,
            report_len,
            &format!("capabilities.{cap_name}.read.parse"),
        )?;
        if read.parse.map == Some(ParseMap::Wire) && !cap.supports_wire_map() {
            return Err(ModuleError::Validation(format!(
                "capabilities.{cap_name}.read.parse.map='wire' is only valid for enum or toggle capabilities"
            )));
        }
    }

    if let Some(write) = cap.write_op() {
        let allow_wire = cap.supports_wire_map();
        validate_template_in_scope(
            &write.send,
            false,
            scope,
            true,
            allow_wire,
            report_len,
            &format!("capabilities.{cap_name}.write.send"),
        )?;
        if let Some(cs) = &write.checksum {
            checksum::validate_spec(cs, report_len)?;
        }
        if let Some(expect) = &write.expect {
            validate_template_in_scope(
                expect,
                true,
                scope,
                true,
                allow_wire,
                report_len,
                &format!("capabilities.{cap_name}.write.expect"),
            )?;
        }
    }

    Ok(())
}

fn validate_template_in_scope(
    raw: &str,
    allow_wildcards: bool,
    scope: &BTreeSet<String>,
    allow_value: bool,
    allow_wire: bool,
    report_len: usize,
    context: &str,
) -> Result<(), ModuleError> {
    let parsed = template::Template::parse(raw, allow_wildcards)?;
    if parsed.byte_len() > report_len {
        return Err(ModuleError::Validation(format!(
            "{context}: template byte length {} exceeds report_length {report_len}",
            parsed.byte_len()
        )));
    }
    for (name, is_wire, _ty) in parsed.placeholders() {
        if name == "value" {
            if !allow_value {
                return Err(ModuleError::Validation(format!(
                    "{context}: placeholder 'value' is only allowed in capability write templates"
                )));
            }
            if is_wire && !allow_wire {
                return Err(ModuleError::Validation(format!(
                    "{context}: '{{value:wire:...}}' is only valid for enum or toggle capabilities"
                )));
            }
        } else if !scope.contains(name) {
            return Err(ModuleError::UnknownVariable(name.to_owned()));
        }
    }
    Ok(())
}

fn validate_offset(
    offset: usize,
    value_type: ValueType,
    report_len: usize,
    context: &str,
) -> Result<(), ModuleError> {
    let end = offset.checked_add(value_type.byte_len()).ok_or_else(|| {
        ModuleError::Validation(format!("{context}: offset {offset} overflows usize"))
    })?;
    if end > report_len {
        return Err(ModuleError::Validation(format!(
            "{context}: bytes {offset}..{end} exceed report_length {report_len}"
        )));
    }
    Ok(())
}

/// Minimal HID report transport abstraction consumed by [`Engine`].
pub trait IoTransport {
    fn send(&self, report_type: ReportType, data: &[u8]) -> Result<(), ModuleError>;
    fn receive(
        &self,
        report_type: ReportType,
        buf: &mut [u8],
        timeout_ms: u32,
    ) -> Result<usize, ModuleError>;
}

impl<T: IoTransport + ?Sized> IoTransport for &T {
    fn send(&self, report_type: ReportType, data: &[u8]) -> Result<(), ModuleError> {
        (**self).send(report_type, data)
    }

    fn receive(
        &self,
        report_type: ReportType,
        buf: &mut [u8],
        timeout_ms: u32,
    ) -> Result<usize, ModuleError> {
        (**self).receive(report_type, buf, timeout_ms)
    }
}

/// [`IoTransport`] implementation backed by a live [`HidHandle`].
#[derive(Debug)]
pub struct HidTransport {
    handle: HidHandle,
}

impl HidTransport {
    pub fn new(handle: HidHandle) -> Self {
        Self { handle }
    }

    pub fn into_handle(self) -> HidHandle {
        self.handle
    }
}

impl IoTransport for HidTransport {
    fn send(&self, report_type: ReportType, data: &[u8]) -> Result<(), ModuleError> {
        match report_type {
            ReportType::Output => self
                .handle
                .write(data)
                .map(|_| ())
                .map_err(|err| ModuleError::Transport(err.to_string())),
            ReportType::Feature => self
                .handle
                .as_hidapi()
                .send_feature_report(data)
                .map_err(|err| ModuleError::Transport(err.to_string())),
            ReportType::Input => Err(ModuleError::Transport(
                "cannot send an input report".to_owned(),
            )),
        }
    }

    fn receive(
        &self,
        report_type: ReportType,
        buf: &mut [u8],
        timeout_ms: u32,
    ) -> Result<usize, ModuleError> {
        match report_type {
            ReportType::Input => {
                let ms = i32::try_from(timeout_ms).unwrap_or(i32::MAX);
                self.handle
                    .read_timeout(buf, ms)
                    .map_err(|err| ModuleError::Transport(err.to_string()))
            }
            ReportType::Feature => self
                .handle
                .get_feature_report(buf)
                .map_err(|err| ModuleError::Transport(err.to_string())),
            ReportType::Output => Err(ModuleError::Transport(
                "cannot receive an output report".to_owned(),
            )),
        }
    }
}

/// Stateful interpreter for a validated [`Module`] over an [`IoTransport`].
#[derive(Debug)]
pub struct Engine<T: IoTransport> {
    module: Module,
    transport: T,
    vars: BTreeMap<String, i64>,
    session_done: bool,
    apply_settle: bool,
    last_write: Option<Instant>,
}

impl<T: IoTransport> Engine<T> {
    /// Construct a new engine initialized with the module's `constants`.
    pub fn new(module: Module, transport: T) -> Self {
        let vars = module.constants.clone();
        Self {
            module,
            transport,
            vars,
            session_done: false,
            apply_settle: true,
            last_write: None,
        }
    }

    /// Enable or disable `quirks.settle_ms` sleeping (disabled during offline replay).
    pub fn with_settle(mut self, enabled: bool) -> Self {
        self.apply_settle = enabled;
        self
    }

    pub fn module(&self) -> &Module {
        &self.module
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub fn into_transport(self) -> T {
        self.transport
    }

    pub fn vars(&self) -> &BTreeMap<String, i64> {
        &self.vars
    }

    /// Execute the module's ordered `session` steps and store captured variables.
    pub fn run_session(&mut self) -> Result<(), ModuleError> {
        let send_type = ReportType::from(self.module.transport.send);
        let report_len = self.module.transport.report_length;
        let error_pattern = self.render_error_pattern()?;
        let steps = self.module.session.clone();

        for step in &steps {
            let out = render(&step.send, &self.vars, report_len, step.checksum.as_ref())?;
            let report_id_hint = out.first().copied().unwrap_or(0);
            self.transport.send(send_type, &out)?;

            if step.expect.is_some() || step.capture.is_some() {
                let expect_pattern = match &step.expect {
                    Some(tpl) => Some(render_expect(tpl, &self.vars, None)?),
                    None => None,
                };
                let reply = self.wait_for_reply(
                    report_id_hint,
                    expect_pattern.as_deref(),
                    error_pattern.as_deref(),
                )?;
                if let Some(cap) = &step.capture {
                    let captured = parse_reply_value(&reply, cap.offset, cap.value_type)?;
                    self.vars.insert(step.id.clone(), captured);
                }
            }
        }

        self.session_done = true;
        Ok(())
    }

    /// Ensure the `session` steps have run at least once.
    pub fn ensure_session(&mut self) -> Result<(), ModuleError> {
        if !self.session_done {
            self.run_session()?;
        }
        Ok(())
    }

    /// Read a capability's current logical value.
    ///
    /// Returns `Ok(None)` when the capability does not declare a `read` operation
    /// (write-only setting whose current value is unknown).
    pub fn read(&mut self, cap: &str) -> Result<Option<i64>, ModuleError> {
        let spec = self
            .module
            .capabilities
            .get(cap)
            .cloned()
            .ok_or_else(|| ModuleError::UnknownCapability(cap.to_owned()))?;

        let Some(read_op) = spec.read_op() else {
            return Ok(None);
        };

        self.ensure_session()?;

        let send_type = ReportType::from(self.module.transport.send);
        let report_len = self.module.transport.report_length;
        let out = render(
            &read_op.send,
            &self.vars,
            report_len,
            read_op.checksum.as_ref(),
        )?;
        let report_id_hint = out.first().copied().unwrap_or(0);
        self.transport.send(send_type, &out)?;

        let expect_pattern = match &read_op.expect {
            Some(tpl) => Some(render_expect(tpl, &self.vars, None)?),
            None => None,
        };
        let error_pattern = self.render_error_pattern()?;

        let reply = self.wait_for_reply(
            report_id_hint,
            expect_pattern.as_deref(),
            error_pattern.as_deref(),
        )?;

        let raw_val = parse_reply_value(&reply, read_op.parse.offset, read_op.parse.value_type)?;
        let logical = if read_op.parse.map == Some(ParseMap::Wire) {
            spec.wire_to_logical(cap, raw_val)?
        } else {
            raw_val
        };

        Ok(Some(logical))
    }

    /// Validate `value` against `cap` and write it to the device.
    pub fn write(&mut self, cap: &str, value: i64) -> Result<(), ModuleError> {
        let spec = self
            .module
            .capabilities
            .get(cap)
            .cloned()
            .ok_or_else(|| ModuleError::UnknownCapability(cap.to_owned()))?;

        // Validate value before running session or sending any bytes.
        let wire_value = spec.logical_to_wire(cap, value)?;

        let write_op = spec
            .write_op()
            .ok_or_else(|| ModuleError::ReadOnlyCapability(cap.to_owned()))?;

        self.ensure_session()?;
        self.enforce_settle();

        let mut call_vars = self.vars.clone();
        call_vars.insert("value".to_owned(), value);

        let send_type = ReportType::from(self.module.transport.send);
        let report_len = self.module.transport.report_length;
        let out = render_with_wire(
            &write_op.send,
            &call_vars,
            Some(wire_value),
            report_len,
            write_op.checksum.as_ref(),
        )?;
        let report_id_hint = out.first().copied().unwrap_or(0);
        self.transport.send(send_type, &out)?;
        self.last_write = Some(Instant::now());

        if let Some(expect_tpl) = &write_op.expect {
            let expect_pattern = render_expect(expect_tpl, &call_vars, Some(wire_value))?;
            let error_pattern = self.render_error_pattern()?;
            let _ = self.wait_for_reply(
                report_id_hint,
                Some(&expect_pattern),
                error_pattern.as_deref(),
            )?;
        }

        Ok(())
    }

    fn enforce_settle(&self) {
        if !self.apply_settle {
            return;
        }
        let Some(settle_ms) = self.module.quirks.settle_ms.filter(|&ms| ms > 0) else {
            return;
        };
        if let Some(prev) = self.last_write {
            let target = Duration::from_millis(settle_ms);
            let elapsed = prev.elapsed();
            if elapsed < target {
                thread::sleep(target - elapsed);
            }
        }
    }

    fn render_error_pattern(&self) -> Result<Option<Vec<Option<u8>>>, ModuleError> {
        match &self.module.transport.error {
            Some(tpl) => Ok(Some(render_expect(tpl, &self.vars, None)?)),
            None => Ok(None),
        }
    }

    fn wait_for_reply(
        &self,
        report_id_hint: u8,
        expect: Option<&[Option<u8>]>,
        error_prefix: Option<&[Option<u8>]>,
    ) -> Result<Vec<u8>, ModuleError> {
        let receive_type = ReportType::from(self.module.transport.receive);
        let timeout_ms = self.module.transport.timeout_ms;
        let deadline = Instant::now() + Duration::from_millis(u64::from(timeout_ms));
        let mut buf = vec![0u8; self.module.transport.report_length.max(64)];

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ModuleError::Timeout { timeout_ms });
            }
            let wait_ms = remaining.as_millis().clamp(1, u128::from(u32::MAX)) as u32;

            buf.fill(0);
            if receive_type == ReportType::Feature {
                buf[0] = report_id_hint;
            }

            let n = self.transport.receive(receive_type, &mut buf, wait_ms)?;
            if n == 0 {
                return Err(ModuleError::Timeout { timeout_ms });
            }

            let pkt = &buf[..n];
            if let Some(err_pat) = error_prefix
                && matches_expect(pkt, err_pat)
            {
                return Err(ModuleError::DeviceError {
                    frame: pkt.to_vec(),
                });
            }

            match expect {
                Some(pat) => {
                    if matches_expect(pkt, pat) {
                        return Ok(pkt.to_vec());
                    }
                }
                None => return Ok(pkt.to_vec()),
            }
        }
    }
}

/// One loaded module together with the filesystem path it was read from.
#[derive(Debug, Clone)]
pub struct RegistryEntry {
    pub path: PathBuf,
    pub module: Module,
}

/// Collection of validated device modules indexed for device matching.
#[derive(Debug, Clone, Default)]
pub struct Registry {
    entries: Vec<RegistryEntry>,
}

impl Registry {
    /// Recursively load and validate every `*.json` file under `dir` in deterministic path order.
    pub fn load_dir(dir: impl AsRef<Path>) -> Result<Self, ModuleError> {
        let dir = dir.as_ref();
        let mut paths = Vec::new();
        collect_json_files(dir, &mut paths)?;
        paths.sort();

        let mut entries = Vec::with_capacity(paths.len());
        let mut seen_ids = BTreeSet::new();
        for path in paths {
            let module = load_file(&path)?;
            if !seen_ids.insert(module.id.clone()) {
                return Err(ModuleError::Validation(format!(
                    "duplicate module id '{}' in '{}'",
                    module.id,
                    path.display()
                )));
            }
            entries.push(RegistryEntry { path, module });
        }

        Ok(Self { entries })
    }

    /// Construct an in-memory registry from already-loaded modules.
    pub fn from_modules(modules: Vec<Module>) -> Self {
        let entries = modules
            .into_iter()
            .map(|module| RegistryEntry {
                path: PathBuf::new(),
                module,
            })
            .collect();
        Self { entries }
    }

    pub fn entries(&self) -> &[RegistryEntry] {
        &self.entries
    }

    pub fn modules(&self) -> impl Iterator<Item = &Module> {
        self.entries.iter().map(|entry| &entry.module)
    }

    /// Return every loaded module whose `match` criteria fit `device`.
    pub fn match_device(&self, device: &HidDeviceInfo) -> Vec<&Module> {
        self.entries
            .iter()
            .filter(|entry| entry.module.matches_device(device))
            .map(|entry| &entry.module)
            .collect()
    }

    /// Return every loaded [`RegistryEntry`] whose `match` criteria fit `device`.
    pub fn match_device_entries(&self, device: &HidDeviceInfo) -> Vec<&RegistryEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.module.matches_device(device))
            .collect()
    }
}

fn collect_json_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), ModuleError> {
    let entries = fs::read_dir(dir).map_err(|err| {
        ModuleError::Io(format!(
            "failed to read directory '{}': {err}",
            dir.display()
        ))
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| {
            ModuleError::Io(format!(
                "failed to read entry in '{}': {err}",
                dir.display()
            ))
        })?;
        let path = entry.path();
        if path.is_dir() {
            collect_json_files(&path, out)?;
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("json") {
            out.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use super::*;

    struct MockIo {
        sent: RefCell<Vec<(ReportType, Vec<u8>)>>,
        replies: RefCell<VecDeque<Vec<u8>>>,
    }

    impl MockIo {
        fn with_replies(replies: Vec<Vec<u8>>) -> Self {
            Self {
                sent: RefCell::new(Vec::new()),
                replies: RefCell::new(replies.into()),
            }
        }
    }

    impl IoTransport for MockIo {
        fn send(&self, report_type: ReportType, data: &[u8]) -> Result<(), ModuleError> {
            self.sent.borrow_mut().push((report_type, data.to_vec()));
            Ok(())
        }

        fn receive(
            &self,
            _report_type: ReportType,
            buf: &mut [u8],
            _timeout_ms: u32,
        ) -> Result<usize, ModuleError> {
            match self.replies.borrow_mut().pop_front() {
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
    fn refuses_future_schema_version() {
        let json = r#"{
            "schema_version": 1,
            "id": "future-device",
            "name": "Future Device",
            "match": { "vendor_id": "0x1234", "product_id": "0x5678" },
            "transport": { "send": "output", "receive": "input", "report_length": 8 },
            "capabilities": {
                "dpi": {
                    "kind": "range", "min": 100, "max": 800, "step": 100,
                    "write": { "send": "01 {value:u16be}" }
                }
            }
        }"#;

        let err = load(json).unwrap_err();
        assert!(matches!(
            err,
            ModuleError::UnsupportedSchemaVersion {
                found: 1,
                max_supported: 0
            }
        ));
    }

    #[test]
    fn rejects_unknown_placeholder_at_load_time() {
        let json = r#"{
            "schema_version": 0,
            "id": "bad-placeholder",
            "name": "Bad Placeholder",
            "match": { "vendor_id": "0x1234", "product_id": "0x5678" },
            "transport": { "send": "output", "receive": "input", "report_length": 8 },
            "capabilities": {
                "dpi": {
                    "kind": "range", "min": 100, "max": 800, "step": 100,
                    "write": { "send": "01 {missing_var:u8} {value:u16be}" }
                }
            }
        }"#;

        let err = load(json).unwrap_err();
        assert!(matches!(err, ModuleError::UnknownVariable(ref n) if n == "missing_var"));
    }

    #[test]
    fn write_only_capability_returns_none_without_io() {
        let json = r#"{
            "schema_version": 0,
            "id": "write-only-dev",
            "name": "Write Only Device",
            "match": { "vendor_id": "0x1234", "product_id": "0x5678" },
            "transport": { "send": "feature", "receive": "feature", "report_length": 8 },
            "capabilities": {
                "game_mode": {
                    "kind": "toggle",
                    "on": 255,
                    "off": 0,
                    "write": { "send": "0A {value:wire:u8}" }
                }
            }
        }"#;

        let m = load(json).unwrap();
        let mut engine = Engine::new(m, MockIo::with_replies(vec![]));

        assert_eq!(engine.read("game_mode").unwrap(), None);
        assert!(engine.transport().sent.borrow().is_empty());

        // Invalid toggle value rejected before sending.
        assert!(matches!(
            engine.write("game_mode", 2),
            Err(ModuleError::InvalidValue { .. })
        ));
        assert!(engine.transport().sent.borrow().is_empty());

        // Valid toggle write encodes `on` = 255 (0xFF).
        engine.write("game_mode", 1).unwrap();
        let sent = engine.transport().sent.borrow();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, ReportType::Feature);
        assert_eq!(sent[0].1, vec![0x0A, 0xFF, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn detects_device_error_prefix_and_validates_ranges() {
        let json = r#"{
            "schema_version": 0,
            "id": "err-dev",
            "name": "Error Device",
            "match": { "vendor_id": "0x046D", "product_id": "0xC547" },
            "transport": {
                "send": "output",
                "receive": "input",
                "report_length": 8,
                "error": "11 {dev:u8} FF"
            },
            "constants": { "dev": 1 },
            "capabilities": {
                "dpi": {
                    "kind": "range",
                    "min": 100,
                    "max": 800,
                    "step": 50,
                    "read": {
                        "send": "11 {dev:u8} 07 2B",
                        "expect": "11 {dev:u8} 07 2B",
                        "parse": { "offset": 4, "type": "u16be" }
                    },
                    "write": {
                        "send": "11 {dev:u8} 07 3B {value:u16be}",
                        "expect": "11 {dev:u8} 07 3B"
                    }
                }
            }
        }"#;

        let m = load(json).unwrap();
        let err_frame = vec![0x11, 0x01, 0xFF, 0x07, 0x2B, 0x03, 0x00, 0x00];
        let mut engine = Engine::new(m, MockIo::with_replies(vec![err_frame.clone()]));

        // Step validation prevents any send.
        assert!(matches!(
            engine.write("dpi", 125),
            Err(ModuleError::InvalidValue { .. })
        ));
        assert!(engine.transport().sent.borrow().is_empty());

        // Device error reply is surfaced as ModuleError::DeviceError.
        let err = engine.read("dpi").unwrap_err();
        assert!(matches!(err, ModuleError::DeviceError { frame } if frame == err_frame));
    }

    #[test]
    fn registry_matches_device_by_match_spec() {
        let json = r#"{
            "schema_version": 0,
            "id": "logitech-mouse",
            "name": "Logitech Mouse",
            "match": {
                "vendor_id": "0x046D",
                "product_id": "0xC547",
                "usage_page": "0xFF00",
                "usage": "0x0002"
            },
            "transport": { "send": "output", "receive": "input", "report_length": 20 },
            "capabilities": {
                "dpi": {
                    "kind": "range", "min": 100, "max": 800, "step": 50,
                    "write": { "send": "11 01 07 3B 00 {value:u16be}" }
                }
            }
        }"#;

        let registry = Registry::from_modules(vec![load(json).unwrap()]);

        let matching = HidDeviceInfo {
            path: "p1".to_owned(),
            vendor_id: 0x046D,
            product_id: 0xC547,
            usage_page: 0xFF00,
            usage: 0x0002,
            interface_number: 2,
            release_number: 0x0100,
            manufacturer: Some("Logitech".to_owned()),
            product: Some("USB Receiver".to_owned()),
            serial_present: false,
            bus: "usb".to_owned(),
        };
        let short_collection = HidDeviceInfo {
            usage: 0x0001,
            ..matching.clone()
        };

        assert_eq!(registry.match_device(&matching).len(), 1);
        assert!(registry.match_device(&short_collection).is_empty());
    }
}
