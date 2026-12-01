//! `switchboard-resident` — Switchboard's opt-in Windows tray resident for
//! global monitor brightness hotkeys.
//!
//! Run with no arguments to launch the single-instance tray resident, or pass
//! `--once <delta>` to execute one `ddc::adjust_all(0x10, delta)` adjustment,
//! print the report, and exit without opening a tray icon.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg_attr(not(windows), allow(dead_code))]
mod config;
#[cfg(windows)]
mod win32_tray;

#[cfg(any(windows, test))]
use std::fmt::Write as _;
use std::process::ExitCode;

#[cfg(any(windows, test))]
use switchboard_core::ddc::AdjustReport;

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CliMode {
    Resident,
    Once(i32),
    Help,
}

#[cfg(windows)]
fn main() -> ExitCode {
    let mode = match parse_cli_args(std::env::args().skip(1)) {
        Ok(mode) => mode,
        Err(err) => {
            win32_tray::attach_parent_console_if_needed();
            eprintln!("error: {err}");
            eprintln!("usage: switchboard-resident [--once <delta>]");
            return ExitCode::FAILURE;
        }
    };

    match mode {
        CliMode::Help => {
            win32_tray::attach_parent_console_if_needed();
            println!("Usage: switchboard-resident [--once <delta>]");
            println!("  (no args)       Run the Windows tray resident with global hotkeys");
            println!(
                "  --once <delta>  Adjust all monitors' brightness by <delta>, print report, exit"
            );
            ExitCode::SUCCESS
        }
        CliMode::Once(delta) => {
            win32_tray::attach_parent_console_if_needed();
            run_once(delta)
        }
        CliMode::Resident => match win32_tray::run_resident() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        },
    }
}

#[cfg(not(windows))]
fn main() -> ExitCode {
    eprintln!("Windows only");
    ExitCode::FAILURE
}

#[cfg(windows)]
fn run_once(delta: i32) -> ExitCode {
    match switchboard_core::ddc::adjust_all(switchboard_core::ddc::VCP_BRIGHTNESS, delta) {
        Ok(report) => {
            print!("{}", format_once_report(&report));
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn parse_cli_args<I, S>(args: I) -> Result<CliMode, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut iter = args.into_iter();
    let Some(first) = iter.next() else {
        return Ok(CliMode::Resident);
    };

    let arg = first.as_ref();
    if arg == "--help" || arg == "-h" {
        return Ok(CliMode::Help);
    }

    if let Some(raw_delta) = arg.strip_prefix("--once=") {
        if let Some(extra) = iter.next() {
            return Err(format!("unexpected extra argument '{}'", extra.as_ref()));
        }
        let delta = parse_delta(raw_delta)?;
        return Ok(CliMode::Once(delta));
    }

    if arg == "--once" {
        let Some(raw_delta) = iter.next() else {
            return Err("--once requires an integer <delta>".to_owned());
        };
        if let Some(extra) = iter.next() {
            return Err(format!("unexpected extra argument '{}'", extra.as_ref()));
        }
        let delta = parse_delta(raw_delta.as_ref())?;
        return Ok(CliMode::Once(delta));
    }

    Err(format!("unknown argument '{arg}'"))
}

#[cfg_attr(not(windows), allow(dead_code))]
fn parse_delta(raw: &str) -> Result<i32, String> {
    raw.trim()
        .parse::<i32>()
        .map_err(|e| format!("invalid delta '{raw}': {e}"))
}

#[cfg(any(windows, test))]
fn format_once_report(report: &AdjustReport) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "DDC VCP 0x{:02X} adjust_all (delta {:+}):",
        report.code, report.delta
    );
    if report.monitors.is_empty() && report.skipped.is_empty() {
        out.push_str("  No monitors found.\n");
        return out;
    }

    for m in &report.monitors {
        match &m.error {
            None => {
                let _ = writeln!(out, "  {} ({}): {} -> {}", m.name, m.id, m.before, m.after);
            }
            Some(err) => {
                let _ = writeln!(
                    out,
                    "  {} ({}): {} -> FAILED ({err})",
                    m.name, m.id, m.before
                );
            }
        }
    }

    if !report.skipped.is_empty() {
        let _ = writeln!(out, "Skipped ({}):", report.skipped.len());
        for s in &report.skipped {
            let _ = writeln!(out, "  {} ({}): {}", s.name, s.id, s.error);
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use switchboard_core::ddc::{self, MonitorAdjustResult, SkippedMonitor};

    use super::*;

    #[test]
    fn parses_cli_modes() {
        assert_eq!(
            parse_cli_args(Vec::<&str>::new()).unwrap(),
            CliMode::Resident
        );
        assert_eq!(parse_cli_args(["--once", "10"]).unwrap(), CliMode::Once(10));
        assert_eq!(
            parse_cli_args(["--once", "-10"]).unwrap(),
            CliMode::Once(-10)
        );
        assert_eq!(parse_cli_args(["--once=+2"]).unwrap(), CliMode::Once(2));
        assert_eq!(parse_cli_args(["--once=-2"]).unwrap(), CliMode::Once(-2));
        assert_eq!(parse_cli_args(["--help"]).unwrap(), CliMode::Help);
        assert_eq!(parse_cli_args(["-h"]).unwrap(), CliMode::Help);

        assert!(parse_cli_args(["--once"]).is_err());
        assert!(parse_cli_args(["--once", "abc"]).is_err());
        assert!(parse_cli_args(["--once", "10", "extra"]).is_err());
        assert!(parse_cli_args(["--bogus"]).is_err());
    }

    #[test]
    fn formats_once_report_with_monitors_and_skips() {
        let report = AdjustReport {
            code: ddc::VCP_BRIGHTNESS,
            delta: 10,
            monitors: vec![MonitorAdjustResult {
                id: "GSM778B-1".to_owned(),
                name: "LG ULTRAGEAR".to_owned(),
                before: 40,
                after: 50,
                error: None,
            }],
            skipped: vec![SkippedMonitor {
                id: "DEL40BB-2".to_owned(),
                name: "DELL S2715H".to_owned(),
                error: "monitor busy".to_owned(),
            }],
        };

        let text = format_once_report(&report);
        assert!(text.contains("DDC VCP 0x10 adjust_all (delta +10):"));
        assert!(text.contains("LG ULTRAGEAR (GSM778B-1): 40 -> 50"));
        assert!(text.contains("Skipped (1):"));
        assert!(text.contains("DELL S2715H (DEL40BB-2): monitor busy"));
    }
}
