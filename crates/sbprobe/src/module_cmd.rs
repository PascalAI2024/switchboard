//! `sbprobe module` subcommands and capture trace writing helpers.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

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

fn write_pretty_json_file<T: Serialize>(
    path: &Path,
    value: &T,
    label: &str,
) -> Result<(), String> {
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
    use clap::Parser;

    use super::*;
    use crate::Cli;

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
                "hidpp",
                "dpi",
                "get",
                "--vid",
                "0x046d",
                "--pid",
                "0xc547",
                "--index",
                "1",
                "--trace",
                "cap.json",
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
                "sbprobe",
                "hidpp",
                "rate",
                "get",
                "--vid",
                "0x046d",
                "--pid",
                "0xc547",
                "--index",
                "1",
                "--trace",
                "cap.json",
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
}
