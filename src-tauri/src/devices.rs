//! Module registry loading, matched device state, and engine lifecycle management.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use switchboard_core::hid::{self, HidDeviceInfo};
use switchboard_core::module::{
    self, CapabilitySpec, Engine, EnumValue, HidTransport, Module, ModuleError, Registry,
};

/// Known hardware acronyms kept uppercase when deriving labels from capability ids.
const ACRONYMS: &[&str] = &["dpi", "hz", "id", "led", "lod", "rgb", "usb"];

/// Diagnostic recorded when a module directory or file fails to load at startup.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModuleDiagnostic {
    pub path: String,
    pub message: String,
}

/// One discrete option inside an enum capability view.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EnumOptionView {
    pub value: i64,
    pub label: String,
}

/// UI-facing view of one device capability.
///
/// Fields that do not apply to a capability's `kind` serialize as `null`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityView {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub unit: Option<String>,
    pub readable: bool,
    pub writable: bool,
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub step: Option<i64>,
    pub values: Option<Vec<EnumOptionView>>,
    pub on: Option<i64>,
    pub off: Option<i64>,
}

/// UI-facing view of a connected HID interface matched against a loaded module.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    pub key: String,
    pub name: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub interface_number: i32,
    pub usage_page: u16,
    pub usage: u16,
    pub module_id: String,
    pub capabilities: Vec<CapabilityView>,
}

/// Result returned after writing a capability value.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WriteResult {
    pub value: Option<i64>,
}

struct DeviceSlot {
    module: Module,
    path: String,
    engine: Mutex<Option<Engine<HidTransport>>>,
}

struct AppStateInner {
    registry: Registry,
    diagnostics: Vec<ModuleDiagnostic>,
    slots: Mutex<HashMap<String, Arc<DeviceSlot>>>,
}

/// Managed application state shared across Tauri commands.
#[derive(Clone)]
pub struct AppState {
    inner: Arc<AppStateInner>,
}

impl AppState {
    /// Load modules from `dir` without crashing on invalid files or missing directories.
    pub fn from_modules_dir(dir: Result<PathBuf, String>) -> Self {
        let (registry, diagnostics) = match dir {
            Ok(path) => load_modules_dir(&path),
            Err(message) => (
                Registry::default(),
                vec![ModuleDiagnostic {
                    path: "modules".to_owned(),
                    message,
                }],
            ),
        };

        Self {
            inner: Arc::new(AppStateInner {
                registry,
                diagnostics,
                slots: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Return any module load diagnostics captured at startup.
    pub fn diagnostics(&self) -> Vec<ModuleDiagnostic> {
        self.inner.diagnostics.clone()
    }

    /// Enumerate connected HID interfaces and match them against the loaded registry.
    pub fn list_devices(&self) -> Result<Vec<DeviceView>, String> {
        let hid_devices = hid::enumerate().map_err(|err| err.to_string())?;

        let mut matched: Vec<(String, Module, HidDeviceInfo)> = Vec::new();
        for dev in hid_devices {
            for module in self.inner.registry.match_device(&dev) {
                let key = device_key(&module.id, dev.vendor_id, dev.product_id, &dev.path);
                matched.push((key, module.clone(), dev.clone()));
            }
        }

        let active_keys: HashSet<&str> = matched.iter().map(|(k, _, _)| k.as_str()).collect();
        {
            let mut slots = self
                .inner
                .slots
                .lock()
                .map_err(|err| format!("device state lock poisoned: {err}"))?;
            slots.retain(|key, _| active_keys.contains(key.as_str()));
            for (key, module, dev) in &matched {
                slots.entry(key.clone()).or_insert_with(|| {
                    Arc::new(DeviceSlot {
                        module: module.clone(),
                        path: dev.path.clone(),
                        engine: Mutex::new(None),
                    })
                });
            }
        }

        let views = matched
            .into_iter()
            .map(|(key, module, dev)| device_view(key, &module, &dev))
            .collect();
        Ok(views)
    }

    /// Read a capability's current value, opening and caching the device engine on first use.
    pub fn read_capability(&self, key: &str, cap: &str) -> Result<Option<i64>, String> {
        let slot = self.slot_for(key)?;
        let mut guard = slot
            .engine
            .lock()
            .map_err(|err| format!("device engine lock poisoned: {err}"))?;

        let engine = ensure_engine(&mut guard, &slot.module, &slot.path)?;
        match engine.read(cap) {
            Ok(val) => Ok(val),
            Err(err) => {
                if should_drop_engine(&err) {
                    *guard = None;
                }
                Err(err.to_string())
            }
        }
    }

    /// Write a capability's value, then read it back when the capability is readable.
    pub fn write_capability(
        &self,
        key: &str,
        cap: &str,
        value: i64,
    ) -> Result<WriteResult, String> {
        let slot = self.slot_for(key)?;
        let mut guard = slot
            .engine
            .lock()
            .map_err(|err| format!("device engine lock poisoned: {err}"))?;

        let engine = ensure_engine(&mut guard, &slot.module, &slot.path)?;
        if let Err(err) = engine.write(cap, value) {
            if should_drop_engine(&err) {
                *guard = None;
            }
            return Err(err.to_string());
        }

        match engine.read(cap) {
            Ok(confirmed) => Ok(WriteResult { value: confirmed }),
            Err(err) => {
                if should_drop_engine(&err) {
                    *guard = None;
                }
                Err(err.to_string())
            }
        }
    }

    fn slot_for(&self, key: &str) -> Result<Arc<DeviceSlot>, String> {
        let slots = self
            .inner
            .slots
            .lock()
            .map_err(|err| format!("device state lock poisoned: {err}"))?;
        let found = slots.get(key).cloned();
        found.ok_or_else(|| format!("device '{key}' is no longer connected"))
    }
}

fn ensure_engine<'a>(
    slot: &'a mut Option<Engine<HidTransport>>,
    module: &Module,
    path: &str,
) -> Result<&'a mut Engine<HidTransport>, String> {
    if slot.is_none() {
        let handle = hid::open(path).map_err(|err| err.to_string())?;
        *slot = Some(Engine::new(module.clone(), HidTransport::new(handle)));
    }
    let msg = "failed to initialize device engine";
    slot.as_mut().ok_or_else(|| msg.to_owned())
}

/// Returns `true` when an error indicates broken I/O, session, or transport state
/// so the cached engine should be dropped and reopened on the next call.
fn should_drop_engine(err: &ModuleError) -> bool {
    matches!(
        err,
        ModuleError::Transport(_)
            | ModuleError::Io(_)
            | ModuleError::Timeout { .. }
            | ModuleError::DeviceError { .. }
            | ModuleError::ParseReply(_)
            | ModuleError::UnexpectedWireValue { .. }
    )
}

/// Load every valid `*.json` module under `dir`, collecting per-file errors as diagnostics.
pub fn load_modules_dir(dir: &Path) -> (Registry, Vec<ModuleDiagnostic>) {
    let mut paths = Vec::new();
    let mut diagnostics = Vec::new();
    collect_json_files_tolerant(dir, &mut paths, &mut diagnostics);
    paths.sort();

    let mut modules = Vec::new();
    let mut seen_ids = HashSet::new();

    for path in paths {
        let display_path = path.display().to_string();
        match module::load_file(&path) {
            Ok(loaded) => {
                if seen_ids.insert(loaded.id.clone()) {
                    modules.push(loaded);
                } else {
                    diagnostics.push(ModuleDiagnostic {
                        path: display_path,
                        message: format!("duplicate module id '{}'", loaded.id),
                    });
                }
            }
            Err(err) => {
                diagnostics.push(ModuleDiagnostic {
                    path: display_path,
                    message: err.to_string(),
                });
            }
        }
    }

    (Registry::from_modules(modules), diagnostics)
}

fn collect_json_files_tolerant(
    dir: &Path,
    out: &mut Vec<PathBuf>,
    diagnostics: &mut Vec<ModuleDiagnostic>,
) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            diagnostics.push(ModuleDiagnostic {
                path: dir.display().to_string(),
                message: format!("failed to read modules directory: {err}"),
            });
            return;
        }
    };

    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                diagnostics.push(ModuleDiagnostic {
                    path: dir.display().to_string(),
                    message: format!("failed to read directory entry: {err}"),
                });
                continue;
            }
        };

        let path = entry.path();
        if path.is_dir() {
            collect_json_files_tolerant(&path, out, diagnostics);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("json") {
            out.push(path);
        }
    }
}

/// Stable device key combining module id, VID:PID, and an FNV-1a hash of the interface path.
///
/// Serial numbers are never included.
pub fn device_key(module_id: &str, vendor_id: u16, product_id: u16, path: &str) -> String {
    let path_hash = fnv1a_64(path.as_bytes());
    format!("{module_id}:{vendor_id:04X}:{product_id:04X}:{path_hash:016x}")
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

fn device_view(key: String, module: &Module, dev: &HidDeviceInfo) -> DeviceView {
    let capabilities = module
        .capabilities
        .iter()
        .map(|(id, spec)| capability_view(id, spec))
        .collect();

    DeviceView {
        key,
        name: module.name.clone(),
        vendor_id: dev.vendor_id,
        product_id: dev.product_id,
        interface_number: dev.interface_number,
        usage_page: dev.usage_page,
        usage: dev.usage,
        module_id: module.id.clone(),
        capabilities,
    }
}

fn capability_view(id: &str, spec: &CapabilitySpec) -> CapabilityView {
    let label = format_capability_label(id, spec.label());
    let readable = spec.read_op().is_some();
    let writable = spec.write_op().is_some();
    let unit = spec.unit().map(str::to_owned);

    match spec {
        CapabilitySpec::Range { min, max, step, .. } => CapabilityView {
            id: id.to_owned(),
            label,
            kind: "range".to_owned(),
            unit,
            readable,
            writable,
            min: Some(*min),
            max: Some(*max),
            step: Some(*step),
            values: None,
            on: None,
            off: None,
        },
        CapabilitySpec::Enum { values, .. } => {
            let options = values
                .iter()
                .map(|entry| EnumOptionView {
                    value: entry.value,
                    label: format_enum_option_label(entry, spec.unit()),
                })
                .collect();
            CapabilityView {
                id: id.to_owned(),
                label,
                kind: "enum".to_owned(),
                unit,
                readable,
                writable,
                min: None,
                max: None,
                step: None,
                values: Some(options),
                on: None,
                off: None,
            }
        }
        CapabilitySpec::Toggle { on, off, .. } => CapabilityView {
            id: id.to_owned(),
            label,
            kind: "toggle".to_owned(),
            unit,
            readable,
            writable,
            min: None,
            max: None,
            step: None,
            values: None,
            on: Some(*on),
            off: Some(*off),
        },
    }
}

/// Use an explicit module label when provided; otherwise derive sentence-case words from `id`.
pub fn format_capability_label(id: &str, explicit: Option<&str>) -> String {
    if let Some(label) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return label.to_owned();
    }

    let words: Vec<String> = id
        .split(|c: char| c == '_' || c == '-' || c.is_whitespace())
        .filter(|part| !part.is_empty())
        .enumerate()
        .map(|(index, part)| {
            let lower = part.to_ascii_lowercase();
            if ACRONYMS.contains(&lower.as_str()) {
                lower.to_ascii_uppercase()
            } else if index == 0 {
                capitalize_first(&lower)
            } else {
                lower
            }
        })
        .collect();

    if words.is_empty() {
        id.to_owned()
    } else {
        words.join(" ")
    }
}

fn capitalize_first(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => {
            let mut out = String::with_capacity(word.len());
            for ch in first.to_uppercase() {
                out.push(ch);
            }
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    }
}

fn format_enum_option_label(entry: &EnumValue, unit: Option<&str>) -> String {
    let explicit = entry.label.as_deref().map(str::trim);
    if let Some(label) = explicit.filter(|s| !s.is_empty()) {
        return label.to_owned();
    }

    if let Some(unit) = unit.map(str::trim).filter(|s| !s.is_empty()) {
        format!("{} {unit}", entry.value)
    } else {
        entry.value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn sample_valid_module_json(id: &str) -> String {
        format!(
            r#"{{
                "schema_version": 0,
                "id": "{id}",
                "name": "Sample Mouse",
                "match": {{ "vendor_id": "0x046D", "product_id": "0xC547" }},
                "transport": {{ "send": "output", "receive": "input", "report_length": 20 }},
                "capabilities": {{
                    "dpi": {{
                        "kind": "range",
                        "min": 100,
                        "max": 25600,
                        "step": 50,
                        "unit": "DPI",
                        "read": {{
                            "send": "11 01 07 2B 00",
                            "parse": {{ "offset": 5, "type": "u16be" }}
                        }},
                        "write": {{ "send": "11 01 07 3B 00 {{value:u16be}}" }}
                    }},
                    "polling_rate": {{
                        "kind": "enum",
                        "unit": "Hz",
                        "values": [
                            {{ "value": 1000, "wire": 1 }},
                            {{ "value": 500, "wire": 2 }}
                        ],
                        "write": {{ "send": "11 01 08 2B {{value:wire:u8}}" }}
                    }},
                    "game_mode": {{
                        "kind": "toggle",
                        "on": 1,
                        "off": 0,
                        "label": "Game Mode",
                        "read": {{
                            "send": "11 01 09 1B",
                            "parse": {{ "offset": 4, "type": "u8", "map": "wire" }}
                        }}
                    }}
                }}
            }}"#
        )
    }

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let elapsed = SystemTime::now().duration_since(UNIX_EPOCH);
        let nanos = elapsed.map(|d| d.as_nanos()).unwrap_or(0);
        let pid = std::process::id();
        std::env::temp_dir().join(format!("switchboard-{prefix}-{pid}-{nanos}"))
    }

    #[test]
    fn derives_labels_and_respects_explicit_labels() {
        assert_eq!(format_capability_label("dpi", None), "DPI");
        assert_eq!(format_capability_label("rgb_mode", None), "RGB mode");

        let rate = format_capability_label("polling_rate", None);
        assert_eq!(rate, "Polling rate");

        let lod = format_capability_label("lift-off-distance", None);
        assert_eq!(lod, "Lift off distance");

        let explicit = format_capability_label("dpi", Some("Sensor DPI"));
        assert_eq!(explicit, "Sensor DPI");
    }

    #[test]
    fn device_key_is_stable_and_distinguishes_paths() {
        let a1 = device_key("logitech-mouse", 0x046D, 0xC547, r"\\?\hid#vid_046d#1");
        let a2 = device_key("logitech-mouse", 0x046D, 0xC547, r"\\?\hid#vid_046d#1");
        let b = device_key("logitech-mouse", 0x046D, 0xC547, r"\\?\hid#vid_046d#2");

        assert_eq!(a1, a2);
        assert_ne!(a1, b);
        assert!(a1.starts_with("logitech-mouse:046D:C547:"));
    }

    #[test]
    fn capability_view_serializes_unused_fields_as_null() {
        let loaded = module::load(&sample_valid_module_json("sample-mouse")).unwrap();

        let dpi = capability_view("dpi", &loaded.capabilities["dpi"]);
        let dpi_json = serde_json::to_value(&dpi).unwrap();
        assert_eq!(dpi_json["id"], "dpi");
        assert_eq!(dpi_json["label"], "DPI");
        assert_eq!(dpi_json["kind"], "range");
        assert_eq!(dpi_json["readable"], true);
        assert_eq!(dpi_json["writable"], true);
        assert_eq!(dpi_json["min"], 100);
        assert_eq!(dpi_json["max"], 25600);
        assert_eq!(dpi_json["step"], 50);
        assert!(dpi_json["values"].is_null());
        assert!(dpi_json["on"].is_null());
        assert!(dpi_json["off"].is_null());

        let rate = capability_view("polling_rate", &loaded.capabilities["polling_rate"]);
        let rate_json = serde_json::to_value(&rate).unwrap();
        assert_eq!(rate_json["label"], "Polling rate");
        assert_eq!(rate_json["readable"], false);
        assert_eq!(rate_json["writable"], true);
        assert!(rate_json["min"].is_null());
        assert_eq!(rate_json["values"][0]["label"], "1000 Hz");

        let toggle = capability_view("game_mode", &loaded.capabilities["game_mode"]);
        let toggle_json = serde_json::to_value(&toggle).unwrap();
        assert_eq!(toggle_json["label"], "Game Mode");
        assert_eq!(toggle_json["readable"], true);
        assert_eq!(toggle_json["writable"], false);
        assert_eq!(toggle_json["on"], 1);
        assert_eq!(toggle_json["off"], 0);
        assert!(toggle_json["values"].is_null());
    }

    #[test]
    fn load_modules_dir_collects_diagnostics_without_dropping_valid_modules() {
        let dir = unique_temp_dir("loader-mixed");
        fs::create_dir_all(dir.join("sub")).unwrap();
        let valid_json = sample_valid_module_json("valid-mouse");
        fs::write(dir.join("a-valid.json"), &valid_json).unwrap();
        fs::write(dir.join("b-broken.json"), "{ not valid json").unwrap();
        fs::write(dir.join("sub/c-dup.json"), &valid_json).unwrap();

        let (registry, diagnostics) = load_modules_dir(&dir);
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(registry.entries().len(), 1);
        assert_eq!(registry.entries()[0].module.id, "valid-mouse");
        assert_eq!(diagnostics.len(), 2);
        let has_broken = diagnostics.iter().any(|d| d.path.contains("b-broken.json"));
        let has_dup = diagnostics
            .iter()
            .any(|d| d.path.contains("c-dup.json") && d.message.contains("duplicate"));
        assert!(has_broken);
        assert!(has_dup);
    }

    #[test]
    fn load_modules_dir_handles_missing_directory() {
        let dir = unique_temp_dir("missing-dir");
        let (registry, diagnostics) = load_modules_dir(&dir);

        assert!(registry.entries().is_empty());
        assert_eq!(diagnostics.len(), 1);
    }

    #[test]
    fn should_drop_engine_only_on_io_and_protocol_errors() {
        let transport_err = ModuleError::Transport("boom".to_owned());
        let timeout_err = ModuleError::Timeout { timeout_ms: 1000 };
        let device_err = ModuleError::DeviceError {
            frame: vec![0x11, 0x01, 0xFF],
        };
        let invalid_err = ModuleError::InvalidValue {
            capability: "dpi".to_owned(),
            value: 123,
            reason: "off-step".to_owned(),
        };
        let readonly_err = ModuleError::ReadOnlyCapability("battery".to_owned());

        assert!(should_drop_engine(&transport_err));
        assert!(should_drop_engine(&timeout_err));
        assert!(should_drop_engine(&device_err));
        assert!(!should_drop_engine(&invalid_err));
        assert!(!should_drop_engine(&readonly_err));
    }
}
