//! `sbprobe ddc` subcommands: monitor enumeration, VCP read/safe-write/restore,
//! multi-monitor `set-all`, and optional capabilities inspection.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use clap::Subcommand;
use serde::{Deserialize, Serialize};
use switchboard_core::ddc::{self, MonitorInfo, VcpValue};

/// Delay after a VCP write before reading the value back from the monitor.
const POST_WRITE_SETTLE_MS: u64 = 100;

/// Default delay before restoring the original value during `ddc set` / `ddc set-all`.
const DEFAULT_RESTORE_AFTER_MS: u64 = 2000;

#[derive(Debug, Subcommand)]
pub enum DdcCommand {
    /// List attached monitors with EDID info and DDC/CI reachability
    List,
    /// Read a VCP feature code from a monitor (by stable ID or 0-based index)
    Get {
        /// Monitor ID or 0-based index from `sbprobe ddc list`
        monitor: String,
        /// VCP feature code (e.g. 0x10, 16, brightness, contrast, input, volume, power)
        #[arg(value_parser = parse_vcp_code)]
        code: u8,
    },
    /// Read, save+fsync state, set VCP value, read back, sleep, restore, and read back
    Set {
        /// Monitor ID or 0-based index from `sbprobe ddc list`
        monitor: String,
        /// VCP feature code (e.g. 0x10, 16, brightness, contrast, input, volume)
        #[arg(value_parser = parse_vcp_code)]
        code: u8,
        /// Target value (decimal or 0x-prefixed hex)
        #[arg(value_parser = parse_u16)]
        value: u16,
        /// Path to persist original value before writing
        #[arg(long)]
        state_file: PathBuf,
        /// Milliseconds to wait before restoring the original value
        #[arg(long, default_value_t = DEFAULT_RESTORE_AFTER_MS)]
        restore_after_ms: u64,
        /// Explicitly allow switching input source (VCP 0x60) to a different value
        #[arg(long)]
        allow_input_switch: bool,
    },
    /// Run the safe set/read-back/restore cycle across every DDC-capable monitor
    SetAll {
        /// VCP feature code (e.g. 0x10, 16, brightness, contrast, volume)
        #[arg(value_parser = parse_vcp_code)]
        code: u8,
        /// Target value (decimal or 0x-prefixed hex)
        #[arg(value_parser = parse_u16)]
        value: u16,
        /// Path to persist all original values before writing any monitor
        #[arg(long)]
        state_file: PathBuf,
        /// Milliseconds to wait before restoring original values
        #[arg(long, default_value_t = DEFAULT_RESTORE_AFTER_MS)]
        restore_after_ms: u64,
        /// Explicitly allow switching input source (VCP 0x60) to a different value
        #[arg(long)]
        allow_input_switch: bool,
    },
    /// Restore monitor VCP value(s) from a saved state file
    Restore {
        /// Path to state file written by `ddc set` or `ddc set-all`
        #[arg(long)]
        state_file: PathBuf,
    },
    /// Read raw DDC/CI capabilities string for a monitor (optional; may return none)
    Caps {
        /// Monitor ID or 0-based index from `sbprobe ddc list`
        monitor: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DdcStateEntry {
    monitor_id: String,
    monitor_name: String,
    display_device: String,
    code: u8,
    original: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DdcStateFile {
    entries: Vec<DdcStateEntry>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct VcpGetOutput {
    monitor_id: String,
    monitor_name: String,
    display_device: String,
    code: u8,
    code_hex: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    code_name: Option<String>,
    current: u16,
    max: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    value_name: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct VcpRoundTripEntry {
    monitor_id: String,
    monitor_name: String,
    display_device: String,
    code: u8,
    code_hex: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    code_name: Option<String>,
    state_file: String,
    original: u16,
    set_to: u16,
    after_set: u16,
    after_restore: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct SkippedMonitorOutput {
    monitor_id: String,
    monitor_name: String,
    display_device: String,
    error: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct VcpSetAllOutput {
    code: u8,
    code_hex: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    code_name: Option<String>,
    state_file: String,
    results: Vec<VcpRoundTripEntry>,
    skipped: Vec<SkippedMonitorOutput>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RestoreEntryOutput {
    monitor_id: String,
    monitor_name: String,
    code: u8,
    code_hex: String,
    restored_to: u16,
    read_back: Option<u16>,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CapsOutput {
    monitor_id: String,
    monitor_name: String,
    display_device: String,
    capabilities: Option<String>,
}

struct SetParams<'a> {
    code: u8,
    value: u16,
    state_file: &'a Path,
    restore_after_ms: u64,
    allow_input_switch: bool,
    json: bool,
}

pub fn run(command: DdcCommand, json: bool) -> Result<(), String> {
    match command {
        DdcCommand::List => cmd_list(json),
        DdcCommand::Get { monitor, code } => cmd_get(&monitor, code, json),
        DdcCommand::Set {
            monitor,
            code,
            value,
            state_file,
            restore_after_ms,
            allow_input_switch,
        } => {
            let params = SetParams {
                code,
                value,
                state_file: &state_file,
                restore_after_ms,
                allow_input_switch,
                json,
            };
            cmd_set(&monitor, &params)
        }
        DdcCommand::SetAll {
            code,
            value,
            state_file,
            restore_after_ms,
            allow_input_switch,
        } => {
            let params = SetParams {
                code,
                value,
                state_file: &state_file,
                restore_after_ms,
                allow_input_switch,
                json,
            };
            cmd_set_all(&params)
        }
        DdcCommand::Restore { state_file } => cmd_restore(&state_file, json),
        DdcCommand::Caps { monitor } => cmd_caps(&monitor, json),
    }
}

fn cmd_list(json: bool) -> Result<(), String> {
    let monitors = ddc::list_monitors().map_err(|e| e.to_string())?;
    if json {
        return print_json(&monitors);
    }

    if monitors.is_empty() {
        println!("No monitors found.");
        return Ok(());
    }

    println!(
        "{:<4} {:<32} {:<7} {:<4} {:<4} {:<7} {:<14} NAME",
        "IDX", "ID", "PRIMARY", "DDC", "MFG", "CODE", "DEVICE"
    );
    for (idx, m) in monitors.iter().enumerate() {
        let primary = if m.primary { "yes" } else { "no" };
        let ddc_ok = if m.ddc { "yes" } else { "no" };
        println!(
            "{idx:<4} {:<32} {primary:<7} {ddc_ok:<4} {:<4} 0x{:04x}  {:<14} {}",
            m.id, m.manufacturer, m.product_code, m.display_device, m.name
        );
    }
    Ok(())
}

fn cmd_get(selector: &str, code: u8, json: bool) -> Result<(), String> {
    let monitors = ddc::list_monitors().map_err(|e| e.to_string())?;
    let monitor = resolve_monitor(selector, &monitors)?;
    let val = ddc::get_vcp(&monitor.id, code).map_err(|e| e.to_string())?;

    let value_name = if code == ddc::VCP_INPUT_SOURCE {
        ddc::input_source_name(val.current).map(str::to_owned)
    } else {
        None
    };

    let out = VcpGetOutput {
        monitor_id: monitor.id.clone(),
        monitor_name: monitor.name.clone(),
        display_device: monitor.display_device.clone(),
        code,
        code_hex: format!("0x{code:02X}"),
        code_name: ddc::vcp_code_name(code).map(str::to_owned),
        current: val.current,
        max: val.max,
        value_name,
    };

    if json {
        return print_json(&out);
    }

    let code_label = format_code_label(code);
    if let Some(name) = &out.value_name {
        println!(
            "{} ({}): VCP {code_label} = 0x{:02X} ({name}) [current={}, max={}]",
            out.monitor_name, out.monitor_id, out.current, out.current, out.max
        );
    } else {
        println!(
            "{} ({}): VCP {code_label} = {} / {}",
            out.monitor_name, out.monitor_id, out.current, out.max
        );
    }
    Ok(())
}

fn cmd_set(selector: &str, params: &SetParams<'_>) -> Result<(), String> {
    if ddc::is_read_only_code(params.code) {
        return Err(ddc::DdcError::ReadOnlyCode(params.code).to_string());
    }

    let monitors = ddc::list_monitors().map_err(|e| e.to_string())?;
    let monitor = resolve_monitor(selector, &monitors)?;

    // 1. Read original value.
    let original = ddc::get_vcp(&monitor.id, params.code).map_err(|e| e.to_string())?;

    // Validate before touching disk or writing to hardware.
    ddc::validate_vcp_write(
        params.code,
        params.value,
        Some(original),
        params.allow_input_switch,
    )
    .map_err(|e| e.to_string())?;

    // 2. Save state file + fsync BEFORE sending any write.
    let state = DdcStateFile {
        entries: vec![DdcStateEntry {
            monitor_id: monitor.id.clone(),
            monitor_name: monitor.name.clone(),
            display_device: monitor.display_device.clone(),
            code: params.code,
            original: original.current,
        }],
    };
    write_and_fsync_state_file(params.state_file, &state)?;

    // 3. Write target value.
    ddc::set_vcp(&monitor.id, params.code, params.value).map_err(|e| {
        format!(
            "failed to write VCP 0x{:02X}={} to {}: {e}\nstate file preserved at: {}",
            params.code,
            params.value,
            monitor.id,
            params.state_file.display()
        )
    })?;

    // 4. Wait 100 ms.
    thread::sleep(Duration::from_millis(POST_WRITE_SETTLE_MS));

    // 5. Read back (still attempt restore even if this read fails).
    let after_set_res = ddc::get_vcp(&monitor.id, params.code).map_err(|e| e.to_string());

    // 6. Sleep restore_after_ms.
    thread::sleep(Duration::from_millis(params.restore_after_ms));

    // 7. Restore original value.
    if let Err(err) = ddc::set_vcp(&monitor.id, params.code, original.current) {
        return Err(restore_failure_message(
            params.state_file,
            &format!(
                "failed to restore VCP 0x{:02X}={} on {}: {err}",
                params.code, original.current, monitor.id
            ),
        ));
    }

    // Wait 100 ms before reading back the restored value.
    thread::sleep(Duration::from_millis(POST_WRITE_SETTLE_MS));

    // 8. Read back after restore.
    let after_restore = match ddc::get_vcp(&monitor.id, params.code) {
        Ok(val) => val,
        Err(err) => {
            return Err(restore_failure_message(
                params.state_file,
                &format!(
                    "failed to read back VCP 0x{:02X} after restore on {}: {err}",
                    params.code, monitor.id
                ),
            ));
        }
    };

    if after_restore.current != original.current {
        return Err(restore_failure_message(
            params.state_file,
            &format!(
                "VCP 0x{:02X} read-back after restore on {} was {}, expected original {}",
                params.code, monitor.id, after_restore.current, original.current
            ),
        ));
    }

    let after_set = after_set_res.map_err(|e| {
        format!(
            "VCP 0x{:02X} on {} was restored to {}, but read-back after set failed: {e}",
            params.code, monitor.id, original.current
        )
    })?;

    let out = VcpRoundTripEntry {
        monitor_id: monitor.id.clone(),
        monitor_name: monitor.name.clone(),
        display_device: monitor.display_device.clone(),
        code: params.code,
        code_hex: format!("0x{:02X}", params.code),
        code_name: ddc::vcp_code_name(params.code).map(str::to_owned),
        state_file: params.state_file.display().to_string(),
        original: original.current,
        set_to: params.value,
        after_set: after_set.current,
        after_restore: after_restore.current,
    };

    if params.json {
        print_json(&out)?;
    } else {
        let code_label = format_code_label(params.code);
        println!(
            "DDC VCP {code_label} round-trip complete on {} ({}) [state file: {}]:",
            out.monitor_name, out.monitor_id, out.state_file
        );
        println!("  original:      {}", out.original);
        println!("  set_to:        {}", out.set_to);
        println!("  after_set:     {}", out.after_set);
        println!("  after_restore: {}", out.after_restore);
    }

    Ok(())
}

fn cmd_set_all(params: &SetParams<'_>) -> Result<(), String> {
    if ddc::is_read_only_code(params.code) {
        return Err(ddc::DdcError::ReadOnlyCode(params.code).to_string());
    }

    let monitors = ddc::list_monitors().map_err(|e| e.to_string())?;
    if monitors.is_empty() {
        return Err("no monitors found".to_owned());
    }

    let mut targets: Vec<MonitorInfo> = Vec::new();
    let mut skipped: Vec<SkippedMonitorOutput> = Vec::new();
    for monitor in monitors {
        if monitor.ddc {
            targets.push(monitor);
        } else {
            let probe_error = match ddc::get_vcp(&monitor.id, ddc::VCP_BRIGHTNESS) {
                Err(err) => err.to_string(),
                Ok(_) => {
                    "monitor failed initial DDC/CI brightness probe during list_monitors".to_owned()
                }
            };
            skipped.push(SkippedMonitorOutput {
                monitor_id: monitor.id,
                monitor_name: monitor.name,
                display_device: monitor.display_device,
                error: probe_error,
            });
        }
    }

    // 1. Read and validate EVERY DDC-capable monitor before saving or writing any monitor.
    let mut originals: Vec<(MonitorInfo, VcpValue)> = Vec::with_capacity(targets.len());
    for monitor in targets {
        let current = match ddc::get_vcp(&monitor.id, params.code) {
            Ok(val) => val,
            Err(err) => {
                skipped.push(SkippedMonitorOutput {
                    monitor_id: monitor.id,
                    monitor_name: monitor.name,
                    display_device: monitor.display_device,
                    error: err.to_string(),
                });
                continue;
            }
        };
        ddc::validate_vcp_write(
            params.code,
            params.value,
            Some(current),
            params.allow_input_switch,
        )
        .map_err(|e| format!("validation failed for {}: {e}", monitor.id))?;
        originals.push((monitor, current));
    }

    if originals.is_empty() {
        let out = VcpSetAllOutput {
            code: params.code,
            code_hex: format!("0x{:02X}", params.code),
            code_name: ddc::vcp_code_name(params.code).map(str::to_owned),
            state_file: params.state_file.display().to_string(),
            results: Vec::new(),
            skipped,
        };
        emit_set_all_output(&out, params.json)?;
        return Err(format!(
            "{} monitor(s) skipped (no DDC-capable monitors responded)",
            out.skipped.len()
        ));
    }

    // 2. Save ALL originals + fsync BEFORE writing any monitor.
    let state = DdcStateFile {
        entries: originals
            .iter()
            .map(|(m, orig)| DdcStateEntry {
                monitor_id: m.id.clone(),
                monitor_name: m.name.clone(),
                display_device: m.display_device.clone(),
                code: params.code,
                original: orig.current,
            })
            .collect(),
    };
    write_and_fsync_state_file(params.state_file, &state)?;

    // 3. Write target value to every monitor; on partial failure, immediately restore written ones.
    for (written_count, (monitor, _)) in originals.iter().enumerate() {
        if let Err(err) = ddc::set_vcp(&monitor.id, params.code, params.value) {
            let mut rollback_errs = Vec::new();
            for (prev_mon, prev_orig) in &originals[..written_count] {
                if let Err(re) = ddc::set_vcp(&prev_mon.id, params.code, prev_orig.current) {
                    rollback_errs.push(format!("{}: {re}", prev_mon.id));
                }
            }
            let base = format!(
                "failed to write VCP 0x{:02X}={} on {}: {err}",
                params.code, params.value, monitor.id
            );
            if rollback_errs.is_empty() {
                return Err(format!(
                    "{base} (previously written monitors were restored; state file: {})",
                    params.state_file.display()
                ));
            }
            return Err(restore_failure_message(
                params.state_file,
                &format!("{base}; rollback errors: {}", rollback_errs.join("; ")),
            ));
        }
    }

    // 4. Wait 100 ms.
    thread::sleep(Duration::from_millis(POST_WRITE_SETTLE_MS));

    // 5. Read back from every monitor (always proceed to restore even on read-back failure).
    let after_set_results: Vec<Result<VcpValue, String>> = originals
        .iter()
        .map(|(m, _)| ddc::get_vcp(&m.id, params.code).map_err(|e| e.to_string()))
        .collect();

    // 6. Sleep restore_after_ms.
    thread::sleep(Duration::from_millis(params.restore_after_ms));

    // 7. Restore every monitor (attempt all even if one fails).
    let mut restore_errors: Vec<String> = Vec::new();
    for (monitor, orig) in &originals {
        if let Err(err) = ddc::set_vcp(&monitor.id, params.code, orig.current) {
            restore_errors.push(format!(
                "restore write failed for {} (target {}): {err}",
                monitor.id, orig.current
            ));
        }
    }

    // Wait 100 ms before reading back restored values.
    thread::sleep(Duration::from_millis(POST_WRITE_SETTLE_MS));

    // 8. Read back every monitor and verify it matches its saved original.
    let mut after_restore_values: Vec<u16> = Vec::with_capacity(originals.len());
    for (monitor, orig) in &originals {
        match ddc::get_vcp(&monitor.id, params.code) {
            Ok(val) => {
                if val.current != orig.current {
                    restore_errors.push(format!(
                        "restore verification mismatch for {}: got {}, expected {}",
                        monitor.id, val.current, orig.current
                    ));
                }
                after_restore_values.push(val.current);
            }
            Err(err) => {
                restore_errors.push(format!(
                    "restore read-back failed for {}: {err}",
                    monitor.id
                ));
                after_restore_values.push(0);
            }
        }
    }

    if !restore_errors.is_empty() {
        return Err(restore_failure_message(
            params.state_file,
            &restore_errors.join("; "),
        ));
    }

    // Check if any after_set read failed now that all monitors are safely restored.
    let mut after_set_values: Vec<u16> = Vec::with_capacity(originals.len());
    let mut readback_errors: Vec<String> = Vec::new();
    for ((monitor, _), res) in originals.iter().zip(after_set_results) {
        match res {
            Ok(val) => after_set_values.push(val.current),
            Err(err) => readback_errors.push(format!("{}: {err}", monitor.id)),
        }
    }
    if !readback_errors.is_empty() {
        return Err(format!(
            "all monitors were restored to their originals, but read-back after set failed: {}",
            readback_errors.join("; ")
        ));
    }

    let results: Vec<VcpRoundTripEntry> = originals
        .iter()
        .enumerate()
        .map(|(idx, (monitor, orig))| VcpRoundTripEntry {
            monitor_id: monitor.id.clone(),
            monitor_name: monitor.name.clone(),
            display_device: monitor.display_device.clone(),
            code: params.code,
            code_hex: format!("0x{:02X}", params.code),
            code_name: ddc::vcp_code_name(params.code).map(str::to_owned),
            state_file: params.state_file.display().to_string(),
            original: orig.current,
            set_to: params.value,
            after_set: after_set_values[idx],
            after_restore: after_restore_values[idx],
        })
        .collect();

    let out = VcpSetAllOutput {
        code: params.code,
        code_hex: format!("0x{:02X}", params.code),
        code_name: ddc::vcp_code_name(params.code).map(str::to_owned),
        state_file: params.state_file.display().to_string(),
        results,
        skipped,
    };

    emit_set_all_output(&out, params.json)?;

    if !out.skipped.is_empty() {
        return Err(format!(
            "{} monitor(s) skipped because they did not answer DDC/CI",
            out.skipped.len()
        ));
    }

    Ok(())
}

fn emit_set_all_output(out: &VcpSetAllOutput, json: bool) -> Result<(), String> {
    if json {
        print_json(out)
    } else {
        print!("{}", format_set_all_text(out));
        Ok(())
    }
}

fn format_set_all_text(out: &VcpSetAllOutput) -> String {
    let mut text = String::new();
    let code_label = format_code_label(out.code);
    let _ = writeln!(
        text,
        "DDC VCP {code_label} set-all round-trip complete ({} monitors, {} skipped, state file: {}):",
        out.results.len(),
        out.skipped.len(),
        out.state_file
    );
    for entry in &out.results {
        let _ = writeln!(text, "  {} ({}):", entry.monitor_name, entry.monitor_id);
        let _ = writeln!(text, "    original:      {}", entry.original);
        let _ = writeln!(text, "    set_to:        {}", entry.set_to);
        let _ = writeln!(text, "    after_set:     {}", entry.after_set);
        let _ = writeln!(text, "    after_restore: {}", entry.after_restore);
    }
    if !out.skipped.is_empty() {
        let _ = writeln!(text, "Skipped monitors ({}):", out.skipped.len());
        for s in &out.skipped {
            let _ = writeln!(text, "  {} ({}): {}", s.monitor_name, s.monitor_id, s.error);
        }
    }
    text
}

fn cmd_restore(state_file: &Path, json: bool) -> Result<(), String> {
    let raw = fs::read_to_string(state_file)
        .map_err(|e| format!("failed to read state file '{}': {e}", state_file.display()))?;
    let state: DdcStateFile = serde_json::from_str(&raw)
        .map_err(|e| format!("failed to parse state file '{}': {e}", state_file.display()))?;

    if state.entries.is_empty() {
        return Err(format!(
            "state file '{}' contains no entries",
            state_file.display()
        ));
    }

    let mut outputs: Vec<RestoreEntryOutput> = Vec::with_capacity(state.entries.len());
    let mut failures: Vec<String> = Vec::new();

    for entry in &state.entries {
        if ddc::is_read_only_code(entry.code) {
            let msg = ddc::DdcError::ReadOnlyCode(entry.code).to_string();
            failures.push(format!("{}: {msg}", entry.monitor_id));
            outputs.push(RestoreEntryOutput {
                monitor_id: entry.monitor_id.clone(),
                monitor_name: entry.monitor_name.clone(),
                code: entry.code,
                code_hex: format!("0x{:02X}", entry.code),
                restored_to: entry.original,
                read_back: None,
                ok: false,
                error: Some(msg),
            });
            continue;
        }

        if let Err(err) = ddc::set_vcp(&entry.monitor_id, entry.code, entry.original) {
            let msg = format!("set_vcp failed: {err}");
            failures.push(format!("{}: {msg}", entry.monitor_id));
            outputs.push(RestoreEntryOutput {
                monitor_id: entry.monitor_id.clone(),
                monitor_name: entry.monitor_name.clone(),
                code: entry.code,
                code_hex: format!("0x{:02X}", entry.code),
                restored_to: entry.original,
                read_back: None,
                ok: false,
                error: Some(msg),
            });
            continue;
        }

        thread::sleep(Duration::from_millis(POST_WRITE_SETTLE_MS));

        match ddc::get_vcp(&entry.monitor_id, entry.code) {
            Ok(val) if val.current == entry.original => {
                outputs.push(RestoreEntryOutput {
                    monitor_id: entry.monitor_id.clone(),
                    monitor_name: entry.monitor_name.clone(),
                    code: entry.code,
                    code_hex: format!("0x{:02X}", entry.code),
                    restored_to: entry.original,
                    read_back: Some(val.current),
                    ok: true,
                    error: None,
                });
            }
            Ok(val) => {
                let msg = format!(
                    "verification mismatch: expected {}, got {}",
                    entry.original, val.current
                );
                failures.push(format!("{}: {msg}", entry.monitor_id));
                outputs.push(RestoreEntryOutput {
                    monitor_id: entry.monitor_id.clone(),
                    monitor_name: entry.monitor_name.clone(),
                    code: entry.code,
                    code_hex: format!("0x{:02X}", entry.code),
                    restored_to: entry.original,
                    read_back: Some(val.current),
                    ok: false,
                    error: Some(msg),
                });
            }
            Err(err) => {
                let msg = format!("read-back failed: {err}");
                failures.push(format!("{}: {msg}", entry.monitor_id));
                outputs.push(RestoreEntryOutput {
                    monitor_id: entry.monitor_id.clone(),
                    monitor_name: entry.monitor_name.clone(),
                    code: entry.code,
                    code_hex: format!("0x{:02X}", entry.code),
                    restored_to: entry.original,
                    read_back: None,
                    ok: false,
                    error: Some(msg),
                });
            }
        }
    }

    if json {
        print_json(&outputs)?;
    } else {
        for out in &outputs {
            let status = if out.ok { "ok" } else { "FAILED" };
            match out.read_back {
                Some(rb) => println!(
                    "Restore {} ({}) VCP {}: target={}, read_back={rb} [{status}]",
                    out.monitor_name, out.monitor_id, out.code_hex, out.restored_to
                ),
                None => println!(
                    "Restore {} ({}) VCP {}: target={} [{status} ({})]",
                    out.monitor_name,
                    out.monitor_id,
                    out.code_hex,
                    out.restored_to,
                    out.error.as_deref().unwrap_or("unknown error")
                ),
            }
        }
    }

    if !failures.is_empty() {
        return Err(format!("DDC restore failed: {}", failures.join("; ")));
    }

    Ok(())
}

fn cmd_caps(selector: &str, json: bool) -> Result<(), String> {
    let monitors = ddc::list_monitors().map_err(|e| e.to_string())?;
    let monitor = resolve_monitor(selector, &monitors)?;
    let capabilities = ddc::capabilities(&monitor.id).map_err(|e| e.to_string())?;

    let out = CapsOutput {
        monitor_id: monitor.id.clone(),
        monitor_name: monitor.name.clone(),
        display_device: monitor.display_device.clone(),
        capabilities,
    };

    if json {
        return print_json(&out);
    }

    match &out.capabilities {
        Some(caps) => println!("{} ({}):\n{caps}", out.monitor_name, out.monitor_id),
        None => println!(
            "{} ({}): capabilities string not returned by monitor",
            out.monitor_name, out.monitor_id
        ),
    }
    Ok(())
}

fn resolve_monitor<'a>(
    selector: &str,
    monitors: &'a [MonitorInfo],
) -> Result<&'a MonitorInfo, String> {
    if let Some(m) = monitors.iter().find(|m| m.id == selector) {
        return Ok(m);
    }
    if let Some(m) = monitors
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(selector))
    {
        return Ok(m);
    }
    if let Ok(index) = selector.parse::<usize>() {
        return monitors.get(index).ok_or_else(|| {
            format!(
                "monitor index {index} out of range (found {} monitors)",
                monitors.len()
            )
        });
    }
    Err(format!(
        "monitor '{selector}' not found (run 'sbprobe ddc list' to inspect available monitors)"
    ))
}

fn write_and_fsync_state_file(path: &Path, state: &DdcStateFile) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| {
            format!(
                "failed to create parent directory '{}' for state file: {e}",
                parent.display()
            )
        })?;
    }

    let json = serde_json::to_string_pretty(state)
        .map_err(|e| format!("failed to serialize state file: {e}"))?;
    let mut file = File::create(path)
        .map_err(|e| format!("failed to create state file '{}': {e}", path.display()))?;
    file.write_all(json.as_bytes())
        .and_then(|()| file.write_all(b"\n"))
        .and_then(|()| file.flush())
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("failed to write/fsync state file '{}': {e}", path.display()))?;
    Ok(())
}

fn restore_failure_message(state_file: &Path, reason: &str) -> String {
    let display_path = state_file.display();
    format!(
        "{reason}\nstate file preserved at: {display_path}\nrecover with: sbprobe ddc restore --state-file {display_path}"
    )
}

fn format_code_label(code: u8) -> String {
    match ddc::vcp_code_name(code) {
        Some(name) => format!("0x{code:02X} ({name})"),
        None => format!("0x{code:02X}"),
    }
}

fn print_json<T: Serialize>(value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| format!("JSON serialization failed: {e}"))?;
    println!("{text}");
    Ok(())
}

fn parse_vcp_code(s: &str) -> Result<u8, String> {
    let trimmed = s.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "brightness" => return Ok(ddc::VCP_BRIGHTNESS),
        "contrast" => return Ok(ddc::VCP_CONTRAST),
        "input" | "input-source" | "input_source" => return Ok(ddc::VCP_INPUT_SOURCE),
        "volume" => return Ok(ddc::VCP_VOLUME),
        "power" | "power-mode" | "power_mode" => return Ok(ddc::VCP_POWER_MODE),
        _ => {}
    }

    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u8::from_str_radix(hex, 16).map_err(|e| format!("invalid hex VCP code '{trimmed}': {e}"))
    } else {
        trimmed
            .parse::<u8>()
            .map_err(|e| format!("invalid VCP code '{trimmed}': {e}"))
    }
}

fn parse_u16(s: &str) -> Result<u16, String> {
    let trimmed = s.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u16::from_str_radix(hex, 16).map_err(|e| format!("invalid hex u16 '{trimmed}': {e}"))
    } else {
        trimmed
            .parse::<u16>()
            .map_err(|e| format!("invalid u16 '{trimmed}': {e}"))
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;
    use crate::{Cli, Command};

    fn sample_monitors() -> Vec<MonitorInfo> {
        vec![
            MonitorInfo {
                id: "GSM778B-5&1234abcd&0&UID4352".to_owned(),
                name: "LG ULTRAGEAR".to_owned(),
                manufacturer: "GSM".to_owned(),
                product_code: 0x778B,
                display_device: r"\\.\DISPLAY1".to_owned(),
                primary: true,
                ddc: true,
            },
            MonitorInfo {
                id: "DEL40BB-5&1234abcd&0&UID4353".to_owned(),
                name: "DELL S2715H".to_owned(),
                manufacturer: "DEL".to_owned(),
                product_code: 0x40BB,
                display_device: r"\\.\DISPLAY2".to_owned(),
                primary: false,
                ddc: true,
            },
        ]
    }

    #[test]
    fn parses_vcp_codes_by_hex_decimal_and_name() {
        assert_eq!(parse_vcp_code("0x10").unwrap(), 0x10);
        assert_eq!(parse_vcp_code("0X60").unwrap(), 0x60);
        assert_eq!(parse_vcp_code("16").unwrap(), 0x10);
        assert_eq!(parse_vcp_code("brightness").unwrap(), 0x10);
        assert_eq!(parse_vcp_code("Contrast").unwrap(), 0x12);
        assert_eq!(parse_vcp_code("input-source").unwrap(), 0x60);
        assert_eq!(parse_vcp_code("volume").unwrap(), 0x62);
        assert_eq!(parse_vcp_code("power").unwrap(), 0xD6);
        assert!(parse_vcp_code("0x100").is_err());
        assert!(parse_vcp_code("unknown").is_err());
    }

    #[test]
    fn resolves_monitors_by_id_or_index() {
        let monitors = sample_monitors();

        assert_eq!(
            resolve_monitor("GSM778B-5&1234abcd&0&UID4352", &monitors)
                .unwrap()
                .name,
            "LG ULTRAGEAR"
        );
        assert_eq!(
            resolve_monitor("del40bb-5&1234abcd&0&uid4353", &monitors)
                .unwrap()
                .name,
            "DELL S2715H"
        );
        assert_eq!(
            resolve_monitor("0", &monitors).unwrap().name,
            "LG ULTRAGEAR"
        );
        assert_eq!(resolve_monitor("1", &monitors).unwrap().name, "DELL S2715H");
        assert!(resolve_monitor("2", &monitors).is_err());
        assert!(resolve_monitor("NOPE-1", &monitors).is_err());
    }

    #[test]
    fn parses_all_ddc_cli_subcommands() {
        assert!(Cli::try_parse_from(["sbprobe", "ddc", "list"]).is_ok());
        assert!(Cli::try_parse_from(["sbprobe", "ddc", "list", "--json"]).is_ok());
        assert!(Cli::try_parse_from(["sbprobe", "ddc", "get", "0", "0x10"]).is_ok());
        assert!(Cli::try_parse_from(["sbprobe", "ddc", "get", "GSM778B-1", "brightness"]).is_ok());

        let parsed_set = Cli::try_parse_from([
            "sbprobe",
            "ddc",
            "set",
            "0",
            "0x10",
            "50",
            "--state-file",
            "brightness.json",
        ])
        .unwrap();
        match parsed_set.command {
            Command::Ddc {
                command:
                    DdcCommand::Set {
                        monitor,
                        code,
                        value,
                        restore_after_ms,
                        allow_input_switch,
                        ..
                    },
            } => {
                assert_eq!(monitor, "0");
                assert_eq!(code, 0x10);
                assert_eq!(value, 50);
                assert_eq!(restore_after_ms, 2000);
                assert!(!allow_input_switch);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        assert!(
            Cli::try_parse_from([
                "sbprobe",
                "ddc",
                "set",
                "0",
                "0x60",
                "0x11",
                "--state-file",
                "input.json",
                "--restore-after-ms",
                "1500",
                "--allow-input-switch",
            ])
            .is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "sbprobe",
                "ddc",
                "set-all",
                "0x10",
                "50",
                "--state-file",
                "all.json",
                "--restore-after-ms",
                "2000",
            ])
            .is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "sbprobe",
                "ddc",
                "restore",
                "--state-file",
                "brightness.json",
            ])
            .is_ok()
        );
        assert!(Cli::try_parse_from(["sbprobe", "ddc", "caps", "1", "--json"]).is_ok());
    }

    #[test]
    fn monitor_info_and_state_file_json_contracts() {
        let monitors = sample_monitors();
        let encoded_mon = serde_json::to_string(&monitors[0]).unwrap();
        assert!(encoded_mon.contains("\"id\":\"GSM778B-5&1234abcd&0&UID4352\""));
        assert!(encoded_mon.contains("\"name\":\"LG ULTRAGEAR\""));
        assert!(encoded_mon.contains("\"manufacturer\":\"GSM\""));
        assert!(encoded_mon.contains("\"productCode\":30603"));
        assert!(encoded_mon.contains("\"displayDevice\":"));
        assert!(encoded_mon.contains("\"primary\":true"));
        assert!(encoded_mon.contains("\"ddc\":true"));
        assert!(!encoded_mon.contains("serial"));

        let state = DdcStateFile {
            entries: vec![
                DdcStateEntry {
                    monitor_id: monitors[0].id.clone(),
                    monitor_name: monitors[0].name.clone(),
                    display_device: monitors[0].display_device.clone(),
                    code: 0x10,
                    original: 40,
                },
                DdcStateEntry {
                    monitor_id: monitors[1].id.clone(),
                    monitor_name: monitors[1].name.clone(),
                    display_device: monitors[1].display_device.clone(),
                    code: 0x10,
                    original: 77,
                },
            ],
        };
        let encoded_state = serde_json::to_string(&state).unwrap();
        let decoded: DdcStateFile = serde_json::from_str(&encoded_state).unwrap();
        assert_eq!(decoded, state);

        let msg = restore_failure_message(Path::new("state.json"), "boom");
        assert!(msg.contains("sbprobe ddc restore --state-file state.json"));
    }

    #[test]
    fn set_all_output_reports_skipped_monitors_in_json_and_text() {
        let out = VcpSetAllOutput {
            code: ddc::VCP_BRIGHTNESS,
            code_hex: "0x10".to_owned(),
            code_name: Some("brightness".to_owned()),
            state_file: "all.json".to_owned(),
            results: vec![VcpRoundTripEntry {
                monitor_id: "GSM778B-5&1234abcd&0&UID4352".to_owned(),
                monitor_name: "LG ULTRAGEAR".to_owned(),
                display_device: r"\\.\DISPLAY1".to_owned(),
                code: ddc::VCP_BRIGHTNESS,
                code_hex: "0x10".to_owned(),
                code_name: Some("brightness".to_owned()),
                state_file: "all.json".to_owned(),
                original: 40,
                set_to: 50,
                after_set: 50,
                after_restore: 40,
            }],
            skipped: vec![SkippedMonitorOutput {
                monitor_id: "DEL40BB-5&1234abcd&0&UID4353".to_owned(),
                monitor_name: "DELL S2715H".to_owned(),
                display_device: r"\\.\DISPLAY2".to_owned(),
                error: "Win32 GetVCPFeatureAndVCPFeatureReply failed: monitor busy".to_owned(),
            }],
        };

        let encoded = serde_json::to_string(&out).unwrap();
        assert!(encoded.contains("\"skipped\":[{\"monitorId\":\"DEL40BB-5&1234abcd&0&UID4353\""));
        assert!(encoded.contains("\"monitorName\":\"DELL S2715H\""));
        assert!(
            encoded.contains(
                "\"error\":\"Win32 GetVCPFeatureAndVCPFeatureReply failed: monitor busy\""
            )
        );

        let text = format_set_all_text(&out);
        assert!(text.contains("1 monitors, 1 skipped"));
        assert!(text.contains("Skipped monitors (1):"));
        assert!(text.contains(
            "DELL S2715H (DEL40BB-5&1234abcd&0&UID4353): Win32 GetVCPFeatureAndVCPFeatureReply failed: monitor busy"
        ));
    }
}
