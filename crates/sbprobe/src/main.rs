//! `sbprobe` — Switchboard HID enumeration, read-only reachability probing,
//! and Logitech HID++ 2.0 inspection/safe test-write CLI.
//!
//! Plain text by default; pass `--json` for machine-readable output.
//! Serial numbers are never read, stored, or printed.

mod ddc_cmd;
mod module_cmd;
mod openrgb_cmd;

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use serde::{Deserialize, Serialize};
use switchboard_core::descriptor::ReportKind;
use switchboard_core::hid::{self, HidDeviceInfo};
use switchboard_core::hidpp::{
    self, Client, DpiList, HidApiTransport, ProtocolVersion, RecordingTransport,
};
use switchboard_core::reach::{self, DescriptorOutcome, OpenOutcome};

#[derive(Debug, Parser)]
#[command(
    name = "sbprobe",
    about = "Switchboard HID and Logitech HID++ 2.0 hardware probe CLI"
)]
struct Cli {
    /// Emit machine-readable JSON instead of plain text
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// List attached HID interfaces (never prints serial numbers)
    List,
    /// Read-only reachability probe (open, descriptor, GET_FEATURE only)
    Reach {
        #[arg(long, value_parser = parse_u16)]
        vid: Option<u16>,
        #[arg(long, value_parser = parse_u16)]
        pid: Option<u16>,
    },
    /// Logitech HID++ 2.0 diagnostics and safe test writes
    Hidpp {
        #[command(subcommand)]
        command: HidppCommand,
    },
    /// Declarative device module registry, read/write, and capture replay
    Module {
        #[command(subcommand)]
        command: module_cmd::ModuleCommand,
    },
    /// DDC/CI monitor inspection and safe test writes
    Ddc {
        #[command(subcommand)]
        command: ddc_cmd::DdcCommand,
    },
    /// OpenRGB SDK lighting inspection, safe color writes, and profiles
    Openrgb {
        #[command(flatten)]
        target: openrgb_cmd::OpenRgbArgs,
        #[command(subcommand)]
        command: openrgb_cmd::OpenRgbCommand,
    },
}

#[derive(Debug, Args)]
struct HidppDeviceArgs {
    #[arg(long, value_parser = parse_u16)]
    vid: u16,
    #[arg(long, value_parser = parse_u16)]
    pid: u16,
    #[arg(long, default_value_t = hidpp::DEFAULT_TIMEOUT_MS)]
    timeout_ms: i32,
}

#[derive(Debug, Args)]
struct HidppIndexedArgs {
    #[arg(long, value_parser = parse_u16)]
    vid: u16,
    #[arg(long, value_parser = parse_u16)]
    pid: u16,
    #[arg(long, value_parser = parse_u8)]
    index: u8,
    #[arg(long, default_value_t = hidpp::DEFAULT_TIMEOUT_MS)]
    timeout_ms: i32,
}

#[derive(Debug, Subcommand)]
enum HidppCommand {
    /// Ping device indices 1..=6 (receiver) and 0xFF (wired)
    Ping {
        #[command(flatten)]
        target: HidppDeviceArgs,
    },
    /// Enumerate HID++ 2.0 features via IFeatureSet (0x0001)
    Features {
        #[command(flatten)]
        target: HidppIndexedArgs,
    },
    /// Read or temporarily test-write Adjustable DPI (0x2201)
    Dpi {
        #[command(subcommand)]
        command: DpiCommand,
    },
    /// Read or temporarily test-write Report Rate (0x8060)
    Rate {
        #[command(subcommand)]
        command: RateCommand,
    },
    /// Restore a device setting from a saved state file
    Restore {
        #[arg(long)]
        state_file: PathBuf,
        #[arg(long, default_value_t = hidpp::DEFAULT_TIMEOUT_MS)]
        timeout_ms: i32,
    },
}

#[derive(Debug, Subcommand)]
enum DpiCommand {
    /// Read sensor count, advertised DPI list, and current DPI
    Get {
        #[command(flatten)]
        target: HidppIndexedArgs,
        #[arg(long, default_value_t = 0)]
        sensor: u8,
        /// Record all sent/received HID++ frames to a capture v0 JSON file
        #[arg(long)]
        trace: Option<PathBuf>,
    },
    /// Save current DPI to state file, set value, verify, sleep, and restore
    Set {
        /// Target DPI value (must be in the device's advertised list)
        value: u16,
        #[command(flatten)]
        target: HidppIndexedArgs,
        #[arg(long, default_value_t = 0)]
        sensor: u8,
        #[arg(long)]
        state_file: PathBuf,
        #[arg(long, default_value_t = 1500)]
        restore_after_ms: u64,
        /// Record all sent/received HID++ frames to a capture v0 JSON file
        #[arg(long)]
        trace: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum RateCommand {
    /// Read advertised polling intervals (ms) and current report rate
    Get {
        #[command(flatten)]
        target: HidppIndexedArgs,
        /// Record all sent/received HID++ frames to a capture v0 JSON file
        #[arg(long)]
        trace: Option<PathBuf>,
    },
    /// Save current rate to state file, set interval (ms), verify, sleep, and restore
    Set {
        /// Target polling interval in ms (e.g. 1 = 1000Hz, 2 = 500Hz, 4 = 250Hz, 8 = 125Hz)
        ms: u8,
        #[command(flatten)]
        target: HidppIndexedArgs,
        #[arg(long)]
        state_file: PathBuf,
        #[arg(long, default_value_t = 1500)]
        restore_after_ms: u64,
        /// Record all sent/received HID++ frames to a capture v0 JSON file
        #[arg(long)]
        trace: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StateDevice {
    vid: u16,
    pid: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    product: Option<String>,
    path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingStateFile {
    device: StateDevice,
    index: u8,
    feature: String,
    setting: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    sensor: Option<u8>,
    original: u16,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PingEntry {
    device_index: u8,
    responding: bool,
    protocol: Option<ProtocolVersion>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PingOutput {
    device: StateDevice,
    results: Vec<PingEntry>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DpiGetOutput {
    device: StateDevice,
    index: u8,
    sensor_count: u8,
    sensor: u8,
    current_dpi: u16,
    default_dpi: Option<u16>,
    supported: DpiList,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RateGetOutput {
    device: StateDevice,
    index: u8,
    current_ms: u8,
    current_hz: Option<u16>,
    supported_ms: Vec<u8>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SetRoundTripOutput {
    device: StateDevice,
    index: u8,
    feature: String,
    setting: String,
    state_file: String,
    original: u16,
    set_to: u16,
    after_set: u16,
    after_restore: u16,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RestoreOutput {
    device: StateDevice,
    index: u8,
    feature: String,
    setting: String,
    restored_to: u16,
    read_back: u16,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.command {
        Command::List => cmd_list(cli.json),
        Command::Reach { vid, pid } => cmd_reach(vid, pid, cli.json),
        Command::Hidpp { command } => match command {
            HidppCommand::Ping { target } => cmd_hidpp_ping(&target, cli.json),
            HidppCommand::Features { target } => cmd_hidpp_features(&target, cli.json),
            HidppCommand::Dpi { command } => match command {
                DpiCommand::Get {
                    target,
                    sensor,
                    trace,
                } => cmd_hidpp_dpi_get(&target, sensor, trace.as_deref(), cli.json),
                DpiCommand::Set {
                    value,
                    target,
                    sensor,
                    state_file,
                    restore_after_ms,
                    trace,
                } => cmd_hidpp_dpi_set(
                    value,
                    &target,
                    sensor,
                    &state_file,
                    restore_after_ms,
                    trace.as_deref(),
                    cli.json,
                ),
            },
            HidppCommand::Rate { command } => match command {
                RateCommand::Get { target, trace } => {
                    cmd_hidpp_rate_get(&target, trace.as_deref(), cli.json)
                }
                RateCommand::Set {
                    ms,
                    target,
                    state_file,
                    restore_after_ms,
                    trace,
                } => cmd_hidpp_rate_set(
                    ms,
                    &target,
                    &state_file,
                    restore_after_ms,
                    trace.as_deref(),
                    cli.json,
                ),
            },
            HidppCommand::Restore {
                state_file,
                timeout_ms,
            } => cmd_hidpp_restore(&state_file, timeout_ms, cli.json),
        },
        Command::Module { command } => module_cmd::run(command, cli.json),
        Command::Ddc { command } => ddc_cmd::run(command, cli.json),
        Command::Openrgb { target, command } => openrgb_cmd::run(&target, command, cli.json),
    }
}

fn cmd_list(json: bool) -> Result<(), String> {
    let devices = hid::enumerate().map_err(|e| e.to_string())?;
    if json {
        print_json(&devices)?;
        return Ok(());
    }

    if devices.is_empty() {
        println!("No HID devices found.");
        return Ok(());
    }

    println!(
        "{:<9} {:>5} {:<11} {:<9} {:<6} {:<24} {:<28} PATH",
        "VID:PID", "IFACE", "USAGE", "BUS", "SERIAL", "MANUFACTURER", "PRODUCT"
    );
    for d in &devices {
        let mfg = d.manufacturer.as_deref().unwrap_or("-");
        let prod = d.product.as_deref().unwrap_or("-");
        let serial = if d.serial_present { "yes" } else { "no" };
        println!(
            "{:04x}:{:04x} {:>5} {:04x}:{:04x}   {:<9} {:<6} {:<24} {:<28} {}",
            d.vendor_id,
            d.product_id,
            d.interface_number,
            d.usage_page,
            d.usage,
            d.bus,
            serial,
            mfg,
            prod,
            d.path
        );
    }
    Ok(())
}

fn cmd_reach(vid: Option<u16>, pid: Option<u16>, json: bool) -> Result<(), String> {
    let reports = reach::probe_all(vid, pid).map_err(|e| e.to_string())?;
    if json {
        print_json(&reports)?;
        return Ok(());
    }

    if reports.is_empty() {
        println!("No matching HID interfaces found.");
        return Ok(());
    }

    for r in &reports {
        let d = &r.device;
        let name = d.product.as_deref().unwrap_or("(unnamed)");
        println!(
            "{:04x}:{:04x} iface={} usage={:04x}:{:04x} bus={} product={}",
            d.vendor_id, d.product_id, d.interface_number, d.usage_page, d.usage, d.bus, name
        );
        match &r.open {
            OpenOutcome::Ok => println!("  open: ok"),
            OpenOutcome::Err { error } => println!("  open: err ({error})"),
        }
        match &r.descriptor {
            DescriptorOutcome::Ok { len } => println!("  descriptor: ok ({len} bytes)"),
            DescriptorOutcome::Err { error } => println!("  descriptor: err ({error})"),
        }

        if !r.reports.is_empty() {
            println!("  reports:");
            for rep in &r.reports {
                let kind = match rep.kind {
                    ReportKind::Input => "input",
                    ReportKind::Output => "output",
                    ReportKind::Feature => "feature",
                };
                println!(
                    "    id=0x{:02x} kind={:<7} bits={:<4} bytes={:<3} usage_page=0x{:04x}",
                    rep.report_id, kind, rep.bits, rep.byte_len, rep.usage_page
                );
            }
        }

        if !r.feature_reads.is_empty() {
            println!("  feature_reads:");
            for fr in &r.feature_reads {
                if fr.ok {
                    println!(
                        "    id=0x{:02x} ok len={}",
                        fr.report_id,
                        fr.len.unwrap_or(0)
                    );
                } else {
                    println!(
                        "    id=0x{:02x} err ({})",
                        fr.report_id,
                        fr.error.as_deref().unwrap_or("unknown error")
                    );
                }
            }
        }
    }
    Ok(())
}

fn cmd_hidpp_ping(target: &HidppDeviceArgs, json: bool) -> Result<(), String> {
    let (info, client) = open_hidpp_client(target.vid, target.pid, target.timeout_ms)?;

    let mut indices: Vec<u8> = hidpp::RECEIVER_DEVICE_INDICES.to_vec();
    indices.push(hidpp::DEVICE_INDEX_WIRED);

    let mut results = Vec::with_capacity(indices.len());
    for idx in indices {
        let protocol = client.ping(idx).map_err(|e| e.to_string())?;
        results.push(PingEntry {
            device_index: idx,
            responding: protocol.is_some(),
            protocol,
        });
    }

    let out = PingOutput {
        device: state_device_from_info(&info),
        results,
    };

    if json {
        print_json(&out)?;
        return Ok(());
    }

    println!(
        "HID++ ping on {:04x}:{:04x} ({})",
        info.vendor_id,
        info.product_id,
        info.product.as_deref().unwrap_or("unknown")
    );
    for entry in &out.results {
        match entry.protocol {
            Some(ver) => println!(
                "  index 0x{:02x} ({:>3}): HID++ {ver}",
                entry.device_index, entry.device_index
            ),
            None => println!(
                "  index 0x{:02x} ({:>3}): no response",
                entry.device_index, entry.device_index
            ),
        }
    }
    Ok(())
}

fn cmd_hidpp_features(target: &HidppIndexedArgs, json: bool) -> Result<(), String> {
    let (info, client) = open_hidpp_client(target.vid, target.pid, target.timeout_ms)?;
    let features = client
        .list_features(target.index)
        .map_err(|e| e.to_string())?;

    if json {
        print_json(&features)?;
        return Ok(());
    }

    println!(
        "HID++ features for {:04x}:{:04x} index 0x{:02x} ({}):",
        info.vendor_id,
        info.product_id,
        target.index,
        info.product.as_deref().unwrap_or("unknown")
    );
    for f in &features {
        println!(
            "  [{:>2}] 0x{:04x}  v{}  flags=0x{:02x}  {}",
            f.index,
            f.id,
            f.version,
            f.flags,
            f.name.as_deref().unwrap_or("(unknown)")
        );
    }
    Ok(())
}

struct TraceSession<'a> {
    info: &'a HidDeviceInfo,
    client: &'a Client<RecordingTransport<HidApiTransport>>,
    traced: bool,
}

fn cmd_hidpp_dpi_get(
    target: &HidppIndexedArgs,
    sensor: u8,
    trace: Option<&Path>,
    json: bool,
) -> Result<(), String> {
    let (info, client) = open_recording_hidpp_client(target.vid, target.pid, target.timeout_ms)?;
    let session = TraceSession {
        info: &info,
        client: &client,
        traced: trace.is_some(),
    };
    let result = run_hidpp_dpi_get(&session, target, sensor, json);
    finish_trace(trace, &info, &client, result)
}

fn run_hidpp_dpi_get(
    session: &TraceSession<'_>,
    target: &HidppIndexedArgs,
    sensor: u8,
    json: bool,
) -> Result<(), String> {
    let feat_idx = resolve_session_features(
        session.client,
        target.index,
        session.traced,
        hidpp::FEATURE_ADJUSTABLE_DPI,
    )?;

    session.client.transport().begin_step("probe");
    let sensor_count = session
        .client
        .dpi_sensor_count_at(target.index, feat_idx)
        .map_err(|e| e.to_string())?;
    let supported = session
        .client
        .get_dpi_list_at(target.index, feat_idx, sensor)
        .map_err(|e| e.to_string())?;

    session.client.transport().begin_step("read dpi");
    let current = session
        .client
        .get_dpi_at(target.index, feat_idx, sensor)
        .map_err(|e| e.to_string())?;

    let out = DpiGetOutput {
        device: state_device_from_info(session.info),
        index: target.index,
        sensor_count,
        sensor,
        current_dpi: current.dpi,
        default_dpi: current.default_dpi,
        supported,
    };

    if json {
        print_json(&out)?;
        return Ok(());
    }

    println!(
        "DPI for {:04x}:{:04x} index 0x{:02x} sensor {} (of {}):",
        session.info.vendor_id, session.info.product_id, target.index, sensor, sensor_count
    );
    println!("  current:   {} DPI", out.current_dpi);
    if let Some(def) = out.default_dpi {
        println!("  default:   {def} DPI");
    }
    println!("  supported: {}", out.supported);
    Ok(())
}

fn cmd_hidpp_dpi_set(
    value: u16,
    target: &HidppIndexedArgs,
    sensor: u8,
    state_file: &Path,
    restore_after_ms: u64,
    trace: Option<&Path>,
    json: bool,
) -> Result<(), String> {
    let (info, client) = open_recording_hidpp_client(target.vid, target.pid, target.timeout_ms)?;
    let session = TraceSession {
        info: &info,
        client: &client,
        traced: trace.is_some(),
    };
    let result = run_hidpp_dpi_set(
        &session,
        value,
        target,
        sensor,
        state_file,
        restore_after_ms,
        json,
    );
    finish_trace(trace, &info, &client, result)
}

fn run_hidpp_dpi_set(
    session: &TraceSession<'_>,
    value: u16,
    target: &HidppIndexedArgs,
    sensor: u8,
    state_file: &Path,
    restore_after_ms: u64,
    json: bool,
) -> Result<(), String> {
    let feat_idx = resolve_session_features(
        session.client,
        target.index,
        session.traced,
        hidpp::FEATURE_ADJUSTABLE_DPI,
    )?;

    // 1. Refuse values not in the device's advertised DPI list before touching disk or device.
    session.client.transport().begin_step("probe");
    let supported = session
        .client
        .get_dpi_list_at(target.index, feat_idx, sensor)
        .map_err(|e| e.to_string())?;
    if !supported.contains(value) {
        return Err(format!(
            "refusing DPI {value}: not in device's advertised list ({supported})"
        ));
    }

    // 2. Read current DPI.
    session.client.transport().begin_step("read dpi");
    let original = session
        .client
        .get_dpi_at(target.index, feat_idx, sensor)
        .map_err(|e| e.to_string())?
        .dpi;

    // 3. Persist and fsync the state file BEFORE sending any write to the device.
    let state = SettingStateFile {
        device: state_device_from_info(session.info),
        index: target.index,
        feature: format!("0x{:04x}", hidpp::FEATURE_ADJUSTABLE_DPI),
        setting: "dpi".to_owned(),
        sensor: Some(sensor),
        original,
    };
    write_and_fsync_state_file(state_file, &state)?;

    // 4. Write new DPI.
    session
        .client
        .transport()
        .begin_step(format!("write dpi={value}"));
    session
        .client
        .set_dpi_at(target.index, feat_idx, sensor, value)
        .map_err(|e| format!("failed to write DPI {value}: {e}"))?;

    // 5. Read back after set (still attempt restore even if this read fails).
    session.client.transport().begin_step("read dpi");
    let after_set_res = session
        .client
        .get_dpi_at(target.index, feat_idx, sensor)
        .map(|s| s.dpi)
        .map_err(|e| e.to_string());

    // 6. Sleep.
    thread::sleep(Duration::from_millis(restore_after_ms));

    // 7. Restore original value.
    session
        .client
        .transport()
        .begin_step(format!("write dpi={original}"));
    if let Err(err) = session
        .client
        .set_dpi_at(target.index, feat_idx, sensor, original)
    {
        return Err(restore_failure_message(
            state_file,
            &format!("failed to restore original DPI {original}: {err}"),
        ));
    }

    // 8. Read back after restore.
    session.client.transport().begin_step("read dpi");
    let after_restore = match session.client.get_dpi_at(target.index, feat_idx, sensor) {
        Ok(s) => s.dpi,
        Err(err) => {
            return Err(restore_failure_message(
                state_file,
                &format!("failed to read back DPI after restore: {err}"),
            ));
        }
    };

    if after_restore != original {
        return Err(restore_failure_message(
            state_file,
            &format!(
                "DPI read-back after restore was {after_restore}, expected original {original}"
            ),
        ));
    }

    let after_set = after_set_res.map_err(|e| {
        format!("DPI was restored to {original}, but read-back after set failed: {e}")
    })?;

    let out = SetRoundTripOutput {
        device: state.device,
        index: target.index,
        feature: state.feature,
        setting: state.setting,
        state_file: state_file.display().to_string(),
        original,
        set_to: value,
        after_set,
        after_restore,
    };

    if json {
        print_json(&out)?;
    } else {
        println!("DPI round-trip complete (state file: {}):", out.state_file);
        println!("  original:      {} DPI", out.original);
        println!("  set_to:        {} DPI", out.set_to);
        println!("  after_set:     {} DPI", out.after_set);
        println!("  after_restore: {} DPI", out.after_restore);
    }

    Ok(())
}

fn cmd_hidpp_rate_get(
    target: &HidppIndexedArgs,
    trace: Option<&Path>,
    json: bool,
) -> Result<(), String> {
    let (info, client) = open_recording_hidpp_client(target.vid, target.pid, target.timeout_ms)?;
    let session = TraceSession {
        info: &info,
        client: &client,
        traced: trace.is_some(),
    };
    let result = run_hidpp_rate_get(&session, target, json);
    finish_trace(trace, &info, &client, result)
}

fn run_hidpp_rate_get(
    session: &TraceSession<'_>,
    target: &HidppIndexedArgs,
    json: bool,
) -> Result<(), String> {
    let feat_idx = resolve_session_features(
        session.client,
        target.index,
        session.traced,
        hidpp::FEATURE_REPORT_RATE,
    )?;

    session.client.transport().begin_step("probe");
    let supported_ms = session
        .client
        .get_report_rate_list_at(target.index, feat_idx)
        .map_err(|e| e.to_string())?;

    session.client.transport().begin_step("read polling_rate");
    let current_ms = session
        .client
        .get_report_rate_at(target.index, feat_idx)
        .map_err(|e| e.to_string())?;

    let out = RateGetOutput {
        device: state_device_from_info(session.info),
        index: target.index,
        current_ms,
        current_hz: ms_to_hz(current_ms),
        supported_ms,
    };

    if json {
        print_json(&out)?;
        return Ok(());
    }

    let hz_label = out
        .current_hz
        .map(|hz| format!("{hz} Hz"))
        .unwrap_or_else(|| "unknown Hz".to_owned());
    let supported_str: Vec<String> = out
        .supported_ms
        .iter()
        .map(|&ms| match ms_to_hz(ms) {
            Some(hz) => format!("{ms}ms ({hz}Hz)"),
            None => format!("{ms}ms"),
        })
        .collect();

    println!(
        "Report rate for {:04x}:{:04x} index 0x{:02x}:",
        session.info.vendor_id, session.info.product_id, target.index
    );
    println!("  current:   {} ms ({hz_label})", out.current_ms);
    println!("  supported: {}", supported_str.join(", "));
    Ok(())
}

fn cmd_hidpp_rate_set(
    ms: u8,
    target: &HidppIndexedArgs,
    state_file: &Path,
    restore_after_ms: u64,
    trace: Option<&Path>,
    json: bool,
) -> Result<(), String> {
    let (info, client) = open_recording_hidpp_client(target.vid, target.pid, target.timeout_ms)?;
    let session = TraceSession {
        info: &info,
        client: &client,
        traced: trace.is_some(),
    };
    let result = run_hidpp_rate_set(&session, ms, target, state_file, restore_after_ms, json);
    finish_trace(trace, &info, &client, result)
}

fn run_hidpp_rate_set(
    session: &TraceSession<'_>,
    ms: u8,
    target: &HidppIndexedArgs,
    state_file: &Path,
    restore_after_ms: u64,
    json: bool,
) -> Result<(), String> {
    let feat_idx = resolve_session_features(
        session.client,
        target.index,
        session.traced,
        hidpp::FEATURE_REPORT_RATE,
    )?;

    // 1. Refuse values not in the device's advertised report rate list.
    session.client.transport().begin_step("probe");
    let supported = session
        .client
        .get_report_rate_list_at(target.index, feat_idx)
        .map_err(|e| e.to_string())?;
    if !supported.contains(&ms) {
        return Err(format!(
            "refusing report rate {ms}ms: not in device's advertised list ({supported:?} ms)"
        ));
    }

    // 2. Read current report rate.
    session.client.transport().begin_step("read polling_rate");
    let original = session
        .client
        .get_report_rate_at(target.index, feat_idx)
        .map_err(|e| e.to_string())?;

    // 3. Persist and fsync state file BEFORE any write.
    let state = SettingStateFile {
        device: state_device_from_info(session.info),
        index: target.index,
        feature: format!("0x{:04x}", hidpp::FEATURE_REPORT_RATE),
        setting: "rate".to_owned(),
        sensor: None,
        original: u16::from(original),
    };
    write_and_fsync_state_file(state_file, &state)?;

    // 4. Write new report rate.
    session.client.transport().begin_step(rate_write_action(ms));
    session
        .client
        .set_report_rate_at(target.index, feat_idx, ms)
        .map_err(|e| format!("failed to write report rate {ms}ms: {e}"))?;

    // 5. Read back after set.
    session.client.transport().begin_step("read polling_rate");
    let after_set_res = session
        .client
        .get_report_rate_at(target.index, feat_idx)
        .map_err(|e| e.to_string());

    // 6. Sleep.
    thread::sleep(Duration::from_millis(restore_after_ms));

    // 7. Restore original value.
    session
        .client
        .transport()
        .begin_step(rate_write_action(original));
    if let Err(err) = session
        .client
        .set_report_rate_at(target.index, feat_idx, original)
    {
        return Err(restore_failure_message(
            state_file,
            &format!("failed to restore original report rate {original}ms: {err}"),
        ));
    }

    // 8. Read back after restore.
    session.client.transport().begin_step("read polling_rate");
    let after_restore = match session.client.get_report_rate_at(target.index, feat_idx) {
        Ok(val) => val,
        Err(err) => {
            return Err(restore_failure_message(
                state_file,
                &format!("failed to read back report rate after restore: {err}"),
            ));
        }
    };

    if after_restore != original {
        return Err(restore_failure_message(
            state_file,
            &format!(
                "report rate read-back after restore was {after_restore}ms, expected original {original}ms"
            ),
        ));
    }

    let after_set = after_set_res.map_err(|e| {
        format!("report rate was restored to {original}ms, but read-back after set failed: {e}")
    })?;

    let out = SetRoundTripOutput {
        device: state.device,
        index: target.index,
        feature: state.feature,
        setting: state.setting,
        state_file: state_file.display().to_string(),
        original: u16::from(original),
        set_to: u16::from(ms),
        after_set: u16::from(after_set),
        after_restore: u16::from(after_restore),
    };

    if json {
        print_json(&out)?;
    } else {
        println!(
            "Report rate round-trip complete (state file: {}):",
            out.state_file
        );
        println!("  original:      {} ms", out.original);
        println!("  set_to:        {} ms", out.set_to);
        println!("  after_set:     {} ms", out.after_set);
        println!("  after_restore: {} ms", out.after_restore);
    }

    Ok(())
}

fn cmd_hidpp_restore(state_file: &Path, timeout_ms: i32, json: bool) -> Result<(), String> {
    let raw = fs::read_to_string(state_file)
        .map_err(|e| format!("failed to read state file '{}': {e}", state_file.display()))?;
    let state: SettingStateFile = serde_json::from_str(&raw)
        .map_err(|e| format!("failed to parse state file '{}': {e}", state_file.display()))?;

    let transport = match hidpp::open_long_collection(state.device.vid, state.device.pid) {
        Ok((_info, transport)) => transport,
        Err(_) => hidpp::open_path(&state.device.path).map_err(|e| {
            format!(
                "failed to open device {:04x}:{:04x} (path {}): {e}",
                state.device.vid, state.device.pid, state.device.path
            )
        })?,
    };
    let client = Client::new(transport).with_timeout_ms(timeout_ms);

    let read_back: u16 = match state.setting.as_str() {
        "dpi" => {
            let sensor = state.sensor.unwrap_or(0);
            client
                .set_dpi(state.index, sensor, state.original)
                .map_err(|e| format!("failed to restore DPI {}: {e}", state.original))?;
            client
                .get_dpi(state.index, sensor)
                .map_err(|e| format!("failed to read back DPI after restore: {e}"))?
                .dpi
        }
        "rate" => {
            let ms = u8::try_from(state.original).map_err(|_| {
                format!("invalid saved report rate {} in state file", state.original)
            })?;
            client
                .set_report_rate(state.index, ms)
                .map_err(|e| format!("failed to restore report rate {ms}ms: {e}"))?;
            u16::from(
                client
                    .get_report_rate(state.index)
                    .map_err(|e| format!("failed to read back report rate after restore: {e}"))?,
            )
        }
        other => {
            return Err(format!("unsupported setting '{other}' in state file"));
        }
    };

    let out = RestoreOutput {
        device: state.device,
        index: state.index,
        feature: state.feature,
        setting: state.setting,
        restored_to: state.original,
        read_back,
    };

    if json {
        print_json(&out)?;
    } else {
        println!(
            "Restored {} on {:04x}:{:04x} index 0x{:02x}: target={}, read_back={}",
            out.setting, out.device.vid, out.device.pid, out.index, out.restored_to, out.read_back
        );
    }

    if out.read_back != out.restored_to {
        return Err(format!(
            "restore verification mismatch: expected {}, got {}",
            out.restored_to, out.read_back
        ));
    }

    Ok(())
}

fn open_hidpp_client(
    vid: u16,
    pid: u16,
    timeout_ms: i32,
) -> Result<(HidDeviceInfo, Client<HidApiTransport>), String> {
    let (info, transport) = hidpp::open_long_collection(vid, pid).map_err(|e| e.to_string())?;
    let client = Client::new(transport).with_timeout_ms(timeout_ms);
    Ok((info, client))
}

fn open_recording_hidpp_client(
    vid: u16,
    pid: u16,
    timeout_ms: i32,
) -> Result<(HidDeviceInfo, Client<RecordingTransport<HidApiTransport>>), String> {
    let (info, transport) = hidpp::open_long_collection(vid, pid).map_err(|e| e.to_string())?;
    let client = Client::new(RecordingTransport::new(transport)).with_timeout_ms(timeout_ms);
    Ok((info, client))
}

fn resolve_session_features(
    client: &Client<RecordingTransport<HidApiTransport>>,
    device_index: u8,
    traced: bool,
    primary_feature: u16,
) -> Result<u8, String> {
    if traced {
        client.transport().begin_step("session");
        let dpi_feat = client
            .get_feature(device_index, hidpp::FEATURE_ADJUSTABLE_DPI)
            .map_err(|e| e.to_string())?;
        let rate_feat = client
            .get_feature(device_index, hidpp::FEATURE_REPORT_RATE)
            .map_err(|e| e.to_string())?;
        let chosen = if primary_feature == hidpp::FEATURE_ADJUSTABLE_DPI {
            dpi_feat
        } else {
            rate_feat
        };
        chosen.ok_or_else(|| hidpp::HidppError::FeatureNotSupported(primary_feature).to_string())
    } else {
        client
            .get_feature(device_index, primary_feature)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| hidpp::HidppError::FeatureNotSupported(primary_feature).to_string())
    }
}

fn finish_trace(
    trace: Option<&Path>,
    info: &HidDeviceInfo,
    client: &Client<RecordingTransport<HidApiTransport>>,
    result: Result<(), String>,
) -> Result<(), String> {
    if let Some(trace_path) = trace {
        let steps = client.transport().steps();
        if !steps.is_empty() {
            if result.is_ok() {
                module_cmd::write_trace_capture(trace_path, info, &steps)?;
            } else {
                let _ = module_cmd::write_trace_capture(trace_path, info, &steps);
            }
        }
    }
    result
}

fn rate_write_action(ms: u8) -> String {
    match ms_to_hz(ms) {
        Some(hz) => format!("write polling_rate={hz}"),
        None => format!("write polling_rate={ms}"),
    }
}

fn state_device_from_info(info: &HidDeviceInfo) -> StateDevice {
    StateDevice {
        vid: info.vendor_id,
        pid: info.product_id,
        product: info.product.clone(),
        path: info.path.clone(),
    }
}

fn write_and_fsync_state_file(path: &Path, state: &SettingStateFile) -> Result<(), String> {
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
        "{reason}\nstate file preserved at: {display_path}\nrecover with: sbprobe hidpp restore --state-file {display_path}"
    )
}

fn print_json<T: Serialize>(value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| format!("JSON serialization failed: {e}"))?;
    println!("{text}");
    Ok(())
}

fn ms_to_hz(ms: u8) -> Option<u16> {
    if ms == 0 {
        None
    } else {
        Some(1000 / u16::from(ms))
    }
}

fn parse_u16(s: &str) -> Result<u16, String> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u16::from_str_radix(hex, 16).map_err(|e| format!("invalid hex u16 '{s}': {e}"))
    } else {
        s.parse::<u16>()
            .map_err(|e| format!("invalid u16 '{s}': {e}"))
    }
}

fn parse_u8(s: &str) -> Result<u8, String> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u8::from_str_radix(hex, 16).map_err(|e| format!("invalid hex u8 '{s}': {e}"))
    } else {
        s.parse::<u8>()
            .map_err(|e| format!("invalid u8 '{s}': {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_and_decimal_numbers() {
        assert_eq!(parse_u16("0x046d").unwrap(), 0x046D);
        assert_eq!(parse_u16("0XC547").unwrap(), 0xC547);
        assert_eq!(parse_u16("1133").unwrap(), 0x046D);
        assert!(parse_u16("0xZZZZ").is_err());

        assert_eq!(parse_u8("0xff").unwrap(), 0xFF);
        assert_eq!(parse_u8("1").unwrap(), 1);
        assert!(parse_u8("256").is_err());
    }

    #[test]
    fn parses_all_cli_subcommands() {
        assert!(Cli::try_parse_from(["sbprobe", "list"]).is_ok());
        assert!(Cli::try_parse_from(["sbprobe", "list", "--json"]).is_ok());
        assert!(
            Cli::try_parse_from(["sbprobe", "reach", "--vid", "0x046d", "--pid", "0xc547"]).is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "sbprobe", "hidpp", "ping", "--vid", "0x046d", "--pid", "0xc547"
            ])
            .is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "sbprobe", "hidpp", "features", "--vid", "0x046d", "--pid", "0xc547", "--index",
                "1"
            ])
            .is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "sbprobe", "hidpp", "dpi", "get", "--vid", "0x046d", "--pid", "0xc547", "--index",
                "1"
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
                "--restore-after-ms",
                "1500",
            ])
            .is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "sbprobe", "hidpp", "rate", "get", "--vid", "0x046d", "--pid", "0xc547", "--index",
                "1"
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
            ])
            .is_ok()
        );
        assert!(
            Cli::try_parse_from(["sbprobe", "hidpp", "restore", "--state-file", "dpi.json"])
                .is_ok()
        );
    }

    #[test]
    fn state_file_roundtrip_json_has_expected_keys() {
        let state = SettingStateFile {
            device: StateDevice {
                vid: 0x046D,
                pid: 0xC547,
                product: Some("USB Receiver".to_owned()),
                path: r"\\?\hid#vid_046d&pid_c547".to_owned(),
            },
            index: 1,
            feature: "0x2201".to_owned(),
            setting: "dpi".to_owned(),
            sensor: Some(0),
            original: 800,
        };
        let encoded = serde_json::to_string(&state).unwrap();
        assert!(encoded.contains("\"device\""));
        assert!(encoded.contains("\"index\":1"));
        assert!(encoded.contains("\"feature\":\"0x2201\""));
        assert!(encoded.contains("\"setting\":\"dpi\""));
        assert!(encoded.contains("\"original\":800"));
        assert!(!encoded.contains("serial"));

        let decoded: SettingStateFile = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, state);
    }
}
