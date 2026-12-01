//! `sbprobe module` subcommands and capture trace writing helpers.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clap::Subcommand;
use serde::{Deserialize, Serialize};
use switchboard_core::hid::{self, HidDeviceInfo};
use switchboard_core::hidpp::RecordedStep;
use switchboard_core::module::{self, Engine, HidTransport, Module, Registry, replay};

#[derive(Debug, Subcommand)]
pub enum ModuleCommand {
    /// List modules from the registry that match currently connected HID devices
    List {
        /// Directory containing device module JSON files
        #[arg(long, default_value = "modules")]
        dir: PathBuf,
    },
    /// Read a capability value from the matching device using a module file
    Read {
        /// Path to the device module JSON file
        module: PathBuf,
        /// Capability name declared in the module (e.g. dpi, polling_rate)
        capability: String,
    },
    /// Save current value, write new value, verify, sleep, and restore using a module file
    Write {
        /// Path to the device module JSON file
        module: PathBuf,
        /// Capability name declared in the module (e.g. dpi, polling_rate)
        capability: String,
        /// Target logical value (decimal or 0x-prefixed hex)
        #[arg(allow_hyphen_values = true, value_parser = parse_i64)]
        value: i64,
        /// File where the original value is persisted and fsynced before writing
        #[arg(long)]
        state_file: PathBuf,
        /// Delay in milliseconds before restoring the original value
        #[arg(long, default_value_t = 1500)]
        restore_after_ms: u64,
    },
    /// Replay a recorded capture file against a module and diff every outgoing byte
    Replay {
        /// Path to the device module JSON file
        module: PathBuf,
        /// Path to the capture v0 JSON file
        capture: PathBuf,
    },
    /// Poll readable capabilities and emit timestamped JSONL change events
    Watch {
        /// Path to the device module JSON file
        module: PathBuf,
        /// Capability names declared in the module (e.g. dpi polling_rate)
        #[arg(required = true, num_args = 1..)]
        capabilities: Vec<String>,
        /// Polling interval in milliseconds
        #[arg(long, default_value_t = 500)]
        interval_ms: u64,
        /// Total watch duration in seconds
        #[arg(long)]
        duration_s: u64,
        /// Output JSONL file path (writes to stdout if omitted)
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModuleStateDevice {
    vid: u16,
    pid: u16,
    usage_page: u16,
    usage: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    product: Option<String>,
    path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModuleStateFile {
    module_id: String,
    module_path: String,
    device: ModuleStateDevice,
    capability: String,
    original: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct MatchedModuleOutput {
    module_id: String,
    module_name: String,
    module_path: String,
    capabilities: Vec<String>,
    device: ModuleStateDevice,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ModuleReadOutput {
    module_id: String,
    device: ModuleStateDevice,
    capability: String,
    value: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unit: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ModuleWriteOutput {
    module_id: String,
    device: ModuleStateDevice,
    capability: String,
    state_file: String,
    original: i64,
    set_to: i64,
    after_set: Option<i64>,
    after_restore: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct WatchEvent {
    t: u64,
    qpc: i64,
    #[serde(flatten)]
    payload: WatchEventPayload,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum WatchEventPayload {
    Initial { values: BTreeMap<String, i64> },
    Change { cap: String, from: i64, to: i64 },
    ReadError { cap: String, error: String },
    Final { values: BTreeMap<String, i64> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CapChange {
    cap: String,
    from: i64,
    to: i64,
}

pub fn run(command: ModuleCommand, json: bool) -> Result<(), String> {
    match command {
        ModuleCommand::List { dir } => cmd_list(&dir, json),
        ModuleCommand::Read { module, capability } => cmd_read(&module, &capability, json),
        ModuleCommand::Write {
            module,
            capability,
            value,
            state_file,
            restore_after_ms,
        } => cmd_write(
            &module,
            &capability,
            value,
            &state_file,
            restore_after_ms,
            json,
        ),
        ModuleCommand::Replay { module, capture } => cmd_replay(&module, &capture, json),
        ModuleCommand::Watch {
            module,
            capabilities,
            interval_ms,
            duration_s,
            out,
        } => cmd_watch(
            &module,
            &capabilities,
            interval_ms,
            duration_s,
            out.as_deref(),
        ),
    }
}

/// Write a serial-free, path-free capture v0 JSON file from recorded HID++ steps.
pub(crate) fn write_trace_capture(
    path: &Path,
    device: &HidDeviceInfo,
    steps: &[RecordedStep],
) -> Result<(), String> {
    let capture = replay::Capture::from_hidpp_trace(device, steps);
    write_pretty_json_file(path, &capture, "trace capture")
}

fn cmd_list(dir: &Path, json: bool) -> Result<(), String> {
    let registry = Registry::load_dir(dir).map_err(|e| e.to_string())?;
    let devices = hid::enumerate().map_err(|e| e.to_string())?;

    let mut matches = Vec::new();
    for dev in &devices {
        for entry in registry.match_device_entries(dev) {
            let capabilities = entry.module.capabilities.keys().cloned().collect();
            matches.push(MatchedModuleOutput {
                module_id: entry.module.id.clone(),
                module_name: entry.module.name.clone(),
                module_path: entry.path.display().to_string(),
                capabilities,
                device: state_device_from_info(dev),
            });
        }
    }

    if json {
        print_json(&matches)?;
        return Ok(());
    }

    if matches.is_empty() {
        println!(
            "No connected HID devices match any module in '{}'.",
            dir.display()
        );
        return Ok(());
    }

    for item in &matches {
        println!(
            "{}  ({:04x}:{:04x} usage={:04x}:{:04x})  {}",
            item.module_id,
            item.device.vid,
            item.device.pid,
            item.device.usage_page,
            item.device.usage,
            item.module_name
        );
        println!("  file:         {}", item.module_path);
        println!("  capabilities: {}", item.capabilities.join(", "));
    }

    Ok(())
}

fn cmd_read(module_path: &Path, capability: &str, json: bool) -> Result<(), String> {
    let module = module::load_file(module_path).map_err(|e| e.to_string())?;
    let cap_spec = module
        .capabilities
        .get(capability)
        .ok_or_else(|| {
            let available: Vec<&str> = module.capabilities.keys().map(String::as_str).collect();
            format!(
                "module '{}' has no capability '{capability}' (available: {})",
                module.id,
                available.join(", ")
            )
        })?
        .clone();

    let (info, mut engine) = open_module_engine(module)?;
    let value = engine.read(capability).map_err(|e| e.to_string())?;

    let out = ModuleReadOutput {
        module_id: engine.module().id.clone(),
        device: state_device_from_info(&info),
        capability: capability.to_owned(),
        value,
        unit: cap_spec.unit().map(str::to_owned),
    };

    if json {
        print_json(&out)?;
        return Ok(());
    }

    match (out.value, out.unit.as_deref()) {
        (Some(v), Some(unit)) => println!("{}: {v} {unit}", out.capability),
        (Some(v), None) => println!("{}: {v}", out.capability),
        (None, _) => println!("{}: unknown (write-only capability)", out.capability),
    }

    Ok(())
}

fn cmd_write(
    module_path: &Path,
    capability: &str,
    value: i64,
    state_file: &Path,
    restore_after_ms: u64,
    json: bool,
) -> Result<(), String> {
    let module = module::load_file(module_path).map_err(|e| e.to_string())?;

    // 1. Validate capability and target value BEFORE touching disk or device.
    let cap_spec = module
        .capabilities
        .get(capability)
        .ok_or_else(|| {
            let available: Vec<&str> = module.capabilities.keys().map(String::as_str).collect();
            format!(
                "module '{}' has no capability '{capability}' (available: {})",
                module.id,
                available.join(", ")
            )
        })?
        .clone();

    if cap_spec.write_op().is_none() {
        return Err(format!(
            "capability '{capability}' in module '{}' is read-only",
            module.id
        ));
    }
    if cap_spec.read_op().is_none() {
        return Err(format!(
            "refusing safe round-trip write on write-only capability '{capability}': cannot read original value to restore"
        ));
    }
    cap_spec
        .validate_value(capability, value)
        .map_err(|e| e.to_string())?;

    let module_id = module.id.clone();
    let unit = cap_spec.unit().map(str::to_owned);
    let (info, mut engine) = open_module_engine(module)?;

    // 2. Read current value.
    let original = engine
        .read(capability)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| {
            format!("capability '{capability}' returned unknown state; cannot save original value")
        })?;

    // 3. Persist and fsync the state file BEFORE sending any write to the device.
    let state = ModuleStateFile {
        module_id: module_id.clone(),
        module_path: module_path.display().to_string(),
        device: state_device_from_info(&info),
        capability: capability.to_owned(),
        original,
    };
    write_pretty_json_file(state_file, &state, "state file")?;

    // 4. Write new value.
    engine
        .write(capability, value)
        .map_err(|e| format!("failed to write {capability}={value}: {e}"))?;

    // 5. Read back after set (still attempt restore even if this read fails).
    let after_set_res = engine.read(capability).map_err(|e| e.to_string());

    // 6. Sleep.
    thread::sleep(Duration::from_millis(restore_after_ms));

    // 7. Restore original value.
    if let Err(err) = engine.write(capability, original) {
        return Err(format!(
            "failed to restore original {capability}={original}: {err}\nstate file preserved at: {}",
            state_file.display()
        ));
    }

    // 8. Read back after restore.
    let after_restore = match engine.read(capability) {
        Ok(val) => val,
        Err(err) => {
            return Err(format!(
                "failed to read back {capability} after restore: {err}\nstate file preserved at: {}",
                state_file.display()
            ));
        }
    };

    if after_restore != Some(original) {
        return Err(format!(
            "{capability} read-back after restore was {after_restore:?}, expected original {original}\nstate file preserved at: {}",
            state_file.display()
        ));
    }

    let after_set = after_set_res.map_err(|e| {
        format!("{capability} was restored to {original}, but read-back after set failed: {e}")
    })?;

    let out = ModuleWriteOutput {
        module_id,
        device: state.device,
        capability: capability.to_owned(),
        state_file: state_file.display().to_string(),
        original,
        set_to: value,
        after_set,
        after_restore,
        unit,
    };

    if json {
        print_json(&out)?;
    } else {
        let suffix = out
            .unit
            .as_deref()
            .map(|u| format!(" {u}"))
            .unwrap_or_default();
        println!(
            "{} round-trip complete (state file: {}):",
            out.capability, out.state_file
        );
        println!("  original:      {}{suffix}", out.original);
        println!("  set_to:        {}{suffix}", out.set_to);
        match out.after_set {
            Some(v) => println!("  after_set:     {v}{suffix}"),
            None => println!("  after_set:     unknown"),
        }
        match out.after_restore {
            Some(v) => println!("  after_restore: {v}{suffix}"),
            None => println!("  after_restore: unknown"),
        }
    }

    Ok(())
}

fn cmd_replay(module_path: &Path, capture_path: &Path, json: bool) -> Result<(), String> {
    let module = module::load_file(module_path).map_err(|e| e.to_string())?;
    let capture = replay::load_capture_file(capture_path).map_err(|e| e.to_string())?;
    let report = replay::check(&module, &capture);

    if json {
        print_json(&report)?;
    } else if report.passed {
        println!(
            "REPLAY PASS: {} ({} steps checked, {} skipped, {} frames matched)",
            module.id, report.steps_checked, report.steps_skipped, report.frames_checked
        );
    } else {
        println!(
            "REPLAY FAIL: {} ({} mismatches, {} errors)",
            module.id,
            report.mismatches.len(),
            report.errors.len()
        );
        for mismatch in &report.mismatches {
            println!("  mismatch: {mismatch}");
        }
        for err in &report.errors {
            println!("  error:    {err}");
        }
    }

    if !report.passed {
        return Err(format!(
            "replay failed with {} mismatch(es) and {} error(s)",
            report.mismatches.len(),
            report.errors.len()
        ));
    }

    Ok(())
}

fn cmd_watch(
    module_path: &Path,
    capabilities: &[String],
    interval_ms: u64,
    duration_s: u64,
    out: Option<&Path>,
) -> Result<(), String> {
    if interval_ms == 0 {
        return Err("--interval-ms must be greater than 0".to_owned());
    }

    let module = module::load_file(module_path).map_err(|e| e.to_string())?;
    let mut watch_caps = Vec::with_capacity(capabilities.len());
    for cap in capabilities {
        let spec = module.capabilities.get(cap).ok_or_else(|| {
            let available: Vec<&str> = module.capabilities.keys().map(String::as_str).collect();
            format!(
                "module '{}' has no capability '{cap}' (available: {})",
                module.id,
                available.join(", ")
            )
        })?;
        if spec.read_op().is_none() {
            return Err(format!(
                "capability '{cap}' in module '{}' is write-only and cannot be watched",
                module.id
            ));
        }
        if !watch_caps.contains(cap) {
            watch_caps.push(cap.clone());
        }
    }

    let (_info, mut engine) = open_module_engine(module)?;
    let mut writer = open_watch_writer(out)?;

    let start = Instant::now();
    let interval = Duration::from_millis(interval_ms);
    let deadline = start + Duration::from_secs(duration_s);

    let mut last_values = BTreeMap::new();
    for cap in &watch_caps {
        match engine.read(cap) {
            Ok(Some(val)) => {
                last_values.insert(cap.clone(), val);
            }
            Ok(None) => {}
            Err(err) => {
                write_watch_event(
                    writer.as_mut(),
                    WatchEventPayload::ReadError {
                        cap: cap.clone(),
                        error: err.to_string(),
                    },
                )?;
            }
        }
    }

    write_watch_event(
        writer.as_mut(),
        WatchEventPayload::Initial {
            values: last_values.clone(),
        },
    )?;

    let mut next_tick = Instant::now() + interval;
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let wake_at = next_tick.min(deadline);
        if wake_at > now {
            thread::sleep(wake_at - now);
        }
        if Instant::now() >= deadline {
            break;
        }

        for cap in &watch_caps {
            match engine.read(cap) {
                Ok(Some(val)) => {
                    let (updated, changes) = detect_changes(&last_values, &[(cap.as_str(), val)]);
                    last_values = updated;
                    for change in changes {
                        write_watch_event(
                            writer.as_mut(),
                            WatchEventPayload::Change {
                                cap: change.cap,
                                from: change.from,
                                to: change.to,
                            },
                        )?;
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    write_watch_event(
                        writer.as_mut(),
                        WatchEventPayload::ReadError {
                            cap: cap.clone(),
                            error: err.to_string(),
                        },
                    )?;
                }
            }
        }

        let after_poll = Instant::now();
        let candidate = next_tick + interval;
        next_tick = if candidate <= after_poll {
            after_poll + interval
        } else {
            candidate
        };
    }

    write_watch_event(
        writer.as_mut(),
        WatchEventPayload::Final {
            values: last_values,
        },
    )?;

    Ok(())
}

/// Compare a batch of `(capability, value)` readings against `previous` and return the
/// updated state map together with every capability whose value changed.
///
/// A capability not yet in `previous` establishes its baseline without emitting a change
/// (e.g. after an initial timeout while the device was asleep). Capabilities omitted from
/// `readings` (e.g. on transient read errors) retain their last known value.
fn detect_changes(
    previous: &BTreeMap<String, i64>,
    readings: &[(&str, i64)],
) -> (BTreeMap<String, i64>, Vec<CapChange>) {
    let mut next = previous.clone();
    let mut changes = Vec::new();
    for &(cap, value) in readings {
        match next.entry(cap.to_owned()) {
            Entry::Occupied(mut entry) => {
                let old = *entry.get();
                if old != value {
                    changes.push(CapChange {
                        cap: cap.to_owned(),
                        from: old,
                        to: value,
                    });
                    entry.insert(value);
                }
            }
            Entry::Vacant(entry) => {
                entry.insert(value);
            }
        }
    }
    (next, changes)
}

fn open_watch_writer(out: Option<&Path>) -> Result<Box<dyn Write>, String> {
    match out {
        Some(path) => {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                fs::create_dir_all(parent).map_err(|e| {
                    format!(
                        "failed to create parent directory '{}' for watch output: {e}",
                        parent.display()
                    )
                })?;
            }
            let file = File::create(path)
                .map_err(|e| format!("failed to create watch output '{}': {e}", path.display()))?;
            Ok(Box::new(file))
        }
        None => Ok(Box::new(io::stdout())),
    }
}

fn write_watch_event(writer: &mut dyn Write, payload: WatchEventPayload) -> Result<(), String> {
    let event = WatchEvent {
        t: unix_time_ms(),
        qpc: query_performance_counter(),
        payload,
    };
    let line = serde_json::to_string(&event)
        .map_err(|e| format!("failed to serialize watch event: {e}"))?;
    writer
        .write_all(line.as_bytes())
        .and_then(|()| writer.write_all(b"\n"))
        .and_then(|()| writer.flush())
        .map_err(|e| format!("failed to write watch event: {e}"))
}

fn unix_time_ms() -> u64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    u64::try_from(millis).unwrap_or(u64::MAX)
}

#[cfg(windows)]
fn query_performance_counter() -> i64 {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryPerformanceCounter(lp_performance_count: *mut i64) -> i32;
    }

    let mut counter: i64 = 0;
    // SAFETY: `counter` is a valid, aligned, writable `i64` (`LARGE_INTEGER`) out-pointer.
    let ok = unsafe { QueryPerformanceCounter(&raw mut counter) };
    if ok != 0 { counter } else { 0 }
}

#[cfg(not(windows))]
fn query_performance_counter() -> i64 {
    0
}

fn open_module_engine(module: Module) -> Result<(HidDeviceInfo, Engine<HidTransport>), String> {
    let devices = hid::enumerate().map_err(|e| e.to_string())?;
    let info = devices
        .into_iter()
        .find(|dev| module.matches_device(dev))
        .ok_or_else(|| {
            format!(
                "no connected HID device matches module '{}' ({:04x}:{:04x})",
                module.id, module.match_spec.vendor_id, module.match_spec.product_id
            )
        })?;
    let handle = hid::open(&info.path).map_err(|e| e.to_string())?;
    Ok((info, Engine::new(module, HidTransport::new(handle))))
}

fn state_device_from_info(info: &HidDeviceInfo) -> ModuleStateDevice {
    ModuleStateDevice {
        vid: info.vendor_id,
        pid: info.product_id,
        usage_page: info.usage_page,
        usage: info.usage,
        product: info.product.clone(),
        path: info.path.clone(),
    }
}

fn write_pretty_json_file<T: Serialize>(path: &Path, value: &T, label: &str) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| {
            format!(
                "failed to create parent directory '{}' for {label}: {e}",
                parent.display()
            )
        })?;
    }

    let text = serde_json::to_string_pretty(value)
        .map_err(|e| format!("failed to serialize {label}: {e}"))?;
    let mut file = File::create(path)
        .map_err(|e| format!("failed to create {label} '{}': {e}", path.display()))?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.write_all(b"\n"))
        .and_then(|()| file.flush())
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("failed to write/fsync {label} '{}': {e}", path.display()))?;
    Ok(())
}

fn print_json<T: Serialize>(value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| format!("JSON serialization failed: {e}"))?;
    println!("{text}");
    Ok(())
}

fn parse_i64(s: &str) -> Result<i64, String> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16).map_err(|e| format!("invalid hex i64 '{s}': {e}"))
    } else {
        s.parse::<i64>()
            .map_err(|e| format!("invalid i64 '{s}': {e}"))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use clap::Parser;

    use super::{CapChange, WatchEvent, WatchEventPayload, detect_changes};
    use crate::Cli;

    fn caps(entries: &[(&str, i64)]) -> BTreeMap<String, i64> {
        entries.iter().map(|&(k, v)| (k.to_owned(), v)).collect()
    }

    #[test]
    fn parses_module_and_trace_cli_commands() {
        assert!(Cli::try_parse_from(["sbprobe", "module", "list"]).is_ok());
        assert!(Cli::try_parse_from(["sbprobe", "module", "list", "--dir", "modules"]).is_ok());
        assert!(
            Cli::try_parse_from([
                "sbprobe",
                "module",
                "read",
                "modules/logitech/lightspeed-hidpp-mouse.json",
                "dpi",
            ])
            .is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "sbprobe",
                "module",
                "write",
                "modules/logitech/lightspeed-hidpp-mouse.json",
                "dpi",
                "1600",
                "--state-file",
                "state.json",
                "--restore-after-ms",
                "1500",
            ])
            .is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "sbprobe",
                "module",
                "replay",
                "modules/logitech/lightspeed-hidpp-mouse.json",
                "captures/logitech-lightspeed-hidpp-mouse.json",
            ])
            .is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "sbprobe",
                "module",
                "watch",
                "modules/logitech/lightspeed-hidpp-mouse.json",
                "dpi",
                "polling_rate",
                "--interval-ms",
                "500",
                "--duration-s",
                "60",
                "--out",
                "labels.jsonl",
            ])
            .is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "sbprobe",
                "module",
                "watch",
                "modules/logitech/lightspeed-hidpp-mouse.json",
                "dpi",
                "--duration-s",
                "10",
            ])
            .is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "sbprobe", "hidpp", "dpi", "get", "--vid", "0x046d", "--pid", "0xc547", "--index",
                "1", "--trace", "cap.json",
            ])
            .is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "sbprobe",
                "hidpp",
                "dpi",
                "set",
                "1600",
                "--vid",
                "0x046d",
                "--pid",
                "0xc547",
                "--index",
                "1",
                "--state-file",
                "dpi.json",
                "--trace",
                "cap.json",
            ])
            .is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "sbprobe", "hidpp", "rate", "get", "--vid", "0x046d", "--pid", "0xc547", "--index",
                "1", "--trace", "cap.json",
            ])
            .is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "sbprobe",
                "hidpp",
                "rate",
                "set",
                "2",
                "--vid",
                "0x046d",
                "--pid",
                "0xc547",
                "--index",
                "1",
                "--state-file",
                "rate.json",
                "--trace",
                "cap.json",
            ])
            .is_ok()
        );
    }

    #[test]
    fn detect_changes_reports_only_modified_capabilities() {
        let initial = caps(&[("dpi", 800), ("polling_rate", 1000)]);

        let (same_state, no_changes) =
            detect_changes(&initial, &[("dpi", 800), ("polling_rate", 1000)]);
        assert_eq!(same_state, initial);
        assert!(no_changes.is_empty());

        let (after_dpi, changes) =
            detect_changes(&same_state, &[("dpi", 1600), ("polling_rate", 1000)]);
        assert_eq!(after_dpi, caps(&[("dpi", 1600), ("polling_rate", 1000)]));
        assert_eq!(
            changes,
            vec![CapChange {
                cap: "dpi".to_owned(),
                from: 800,
                to: 1600,
            }]
        );

        let (restored, back_changes) =
            detect_changes(&after_dpi, &[("dpi", 800), ("polling_rate", 500)]);
        assert_eq!(restored, caps(&[("dpi", 800), ("polling_rate", 500)]));
        assert_eq!(
            back_changes,
            vec![
                CapChange {
                    cap: "dpi".to_owned(),
                    from: 1600,
                    to: 800,
                },
                CapChange {
                    cap: "polling_rate".to_owned(),
                    from: 1000,
                    to: 500,
                },
            ]
        );
    }

    #[test]
    fn detect_changes_preserves_state_across_sleep_and_late_baseline() {
        // Mouse asleep at initial read: dpi missing from initial map.
        let initial = caps(&[("polling_rate", 1000)]);

        // First successful read for dpi establishes baseline without emitting a change.
        let (after_wake, wake_changes) = detect_changes(&initial, &[("dpi", 800)]);
        assert_eq!(after_wake, caps(&[("dpi", 800), ("polling_rate", 1000)]));
        assert!(wake_changes.is_empty());

        // Transient timeout omits dpi on a poll; prior value must remain preserved.
        let (during_sleep, sleep_changes) = detect_changes(&after_wake, &[("polling_rate", 1000)]);
        assert_eq!(during_sleep, after_wake);
        assert!(sleep_changes.is_empty());

        // Value changed while asleep; next read detects change from pre-sleep value.
        let (after_second_wake, changes) = detect_changes(&during_sleep, &[("dpi", 1600)]);
        assert_eq!(
            after_second_wake,
            caps(&[("dpi", 1600), ("polling_rate", 1000)])
        );
        assert_eq!(
            changes,
            vec![CapChange {
                cap: "dpi".to_owned(),
                from: 800,
                to: 1600,
            }]
        );
    }

    #[test]
    fn watch_events_serialize_expected_jsonl_without_serials_or_paths() {
        let initial = WatchEvent {
            t: 1_700_000_000_000,
            qpc: 42_000,
            payload: WatchEventPayload::Initial {
                values: caps(&[("dpi", 800), ("polling_rate", 1000)]),
            },
        };
        let initial_json = serde_json::to_string(&initial).unwrap();
        assert_eq!(
            initial_json,
            r#"{"t":1700000000000,"qpc":42000,"kind":"initial","values":{"dpi":800,"polling_rate":1000}}"#
        );

        let change = WatchEvent {
            t: 1_700_000_001_500,
            qpc: 57_000,
            payload: WatchEventPayload::Change {
                cap: "dpi".to_owned(),
                from: 800,
                to: 1600,
            },
        };
        let change_json = serde_json::to_string(&change).unwrap();
        assert_eq!(
            change_json,
            r#"{"t":1700000001500,"qpc":57000,"kind":"change","cap":"dpi","from":800,"to":1600}"#
        );

        let read_err = WatchEvent {
            t: 1_700_000_002_000,
            qpc: 62_000,
            payload: WatchEventPayload::ReadError {
                cap: "dpi".to_owned(),
                error: "timed out after 1000 ms".to_owned(),
            },
        };
        let err_json = serde_json::to_string(&read_err).unwrap();
        assert_eq!(
            err_json,
            r#"{"t":1700000002000,"qpc":62000,"kind":"read-error","cap":"dpi","error":"timed out after 1000 ms"}"#
        );

        let final_ev = WatchEvent {
            t: 1_700_000_060_000,
            qpc: 642_000,
            payload: WatchEventPayload::Final {
                values: caps(&[("dpi", 800), ("polling_rate", 1000)]),
            },
        };
        let final_json = serde_json::to_string(&final_ev).unwrap();
        assert_eq!(
            final_json,
            r#"{"t":1700000060000,"qpc":642000,"kind":"final","values":{"dpi":800,"polling_rate":1000}}"#
        );

        for line in [&initial_json, &change_json, &err_json, &final_json] {
            assert!(!line.contains("serial"));
            assert!(!line.contains("path"));
        }
    }
}
