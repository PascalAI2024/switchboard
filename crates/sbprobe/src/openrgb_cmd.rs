//! `sbprobe openrgb` subcommands: controller listing, LED color inspection,
//! safe state-file-backed color writes (with optional timed restore), and profiles.
//!
//! Controller serial numbers are never read into output structs, state files, or text.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use clap::{Args, Subcommand};
use serde::{Deserialize, Serialize};
use switchboard_core::openrgb::{self, Client, Controller, OpenRgbError, Rgb};

/// Connection options shared by all `sbprobe openrgb` subcommands.
#[derive(Debug, Args)]
pub struct OpenRgbArgs {
    /// OpenRGB SDK server host
    #[arg(long, global = true, default_value = openrgb::DEFAULT_HOST)]
    pub host: String,
    /// OpenRGB SDK server TCP port
    #[arg(long, global = true, default_value_t = openrgb::DEFAULT_PORT)]
    pub port: u16,
}

#[derive(Debug, Subcommand)]
pub enum OpenRgbCommand {
    /// List OpenRGB controllers reported by the SDK server
    List,
    /// Show LED names and current colors for a controller
    Colors {
        /// 0-based controller index from `sbprobe openrgb list`
        index: u32,
    },
    /// Save current colors to state file (fsync), set all LEDs to RRGGBB, read back,
    /// and optionally restore after a delay
    SetColor {
        /// 0-based controller index from `sbprobe openrgb list`
        index: u32,
        /// Target 24-bit color as RRGGBB or #RRGGBB
        #[arg(value_name = "RRGGBB", value_parser = parse_rgb_hex)]
        color: Rgb,
        /// Path to persist original LED colors before writing
        #[arg(long)]
        state_file: PathBuf,
        /// Optional delay in milliseconds before restoring the original LED colors
        #[arg(long)]
        restore_after_ms: Option<u64>,
    },
    /// List saved OpenRGB profiles (protocol v2+)
    Profiles,
    /// Load a saved OpenRGB profile by name (protocol v2+)
    LoadProfile {
        /// Profile name from `sbprobe openrgb profiles`
        name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenRgbStateFile {
    host: String,
    port: u16,
    index: u32,
    controller_name: String,
    colors: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ZoneSummary {
    name: String,
    zone_type: String,
    led_count: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ControllerSummary {
    index: u32,
    name: String,
    vendor: String,
    device_type: String,
    active_mode: Option<String>,
    led_count: usize,
    zones: Vec<ZoneSummary>,
    color_summary: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ListOutput {
    host: String,
    port: u16,
    protocol_version: u32,
    controllers: Vec<ControllerSummary>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct LedColorEntry {
    index: usize,
    name: String,
    hex: String,
    rgb: Rgb,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ColorsOutput {
    host: String,
    port: u16,
    protocol_version: u32,
    index: u32,
    name: String,
    vendor: String,
    device_type: String,
    color_summary: String,
    leds: Vec<LedColorEntry>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SetColorOutput {
    host: String,
    port: u16,
    protocol_version: u32,
    index: u32,
    name: String,
    state_file: String,
    led_count: usize,
    original_summary: String,
    set_to: String,
    after_set_summary: String,
    after_set: Vec<String>,
    restored: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    after_restore_summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    after_restore: Option<Vec<String>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProfilesOutput {
    host: String,
    port: u16,
    protocol_version: u32,
    profiles: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct LoadProfileOutput {
    host: String,
    port: u16,
    protocol_version: u32,
    profile: String,
}

pub fn run(target: &OpenRgbArgs, command: OpenRgbCommand, json: bool) -> Result<(), String> {
    match command {
        OpenRgbCommand::List => cmd_list(target, json),
        OpenRgbCommand::Colors { index } => cmd_colors(target, index, json),
        OpenRgbCommand::SetColor {
            index,
            color,
            state_file,
            restore_after_ms,
        } => cmd_set_color(target, index, color, &state_file, restore_after_ms, json),
        OpenRgbCommand::Profiles => cmd_profiles(target, json),
        OpenRgbCommand::LoadProfile { name } => cmd_load_profile(target, &name, json),
    }
}

fn connect(target: &OpenRgbArgs) -> Result<Client, String> {
    Client::connect(&target.host, target.port, openrgb::DEFAULT_TIMEOUT).map_err(|e| e.to_string())
}

fn fetch_checked_controller(client: &mut Client, index: u32) -> Result<Controller, String> {
    let count = client.controller_count().map_err(|e| e.to_string())?;
    if index >= count {
        return Err(OpenRgbError::InvalidControllerIndex { index, count }.to_string());
    }
    client.controller(index).map_err(|e| e.to_string())
}

fn summarize_controller(ctrl: &Controller) -> ControllerSummary {
    let active_mode = usize::try_from(ctrl.active_mode)
        .ok()
        .and_then(|idx| ctrl.modes.get(idx))
        .map(|mode| mode.name.clone());
    let zones = ctrl
        .zones
        .iter()
        .map(|z| ZoneSummary {
            name: z.name.clone(),
            zone_type: z.zone_type.label().to_owned(),
            led_count: z.leds_count,
        })
        .collect();

    ControllerSummary {
        index: ctrl.index,
        name: ctrl.name.clone(),
        vendor: ctrl.vendor.clone(),
        device_type: ctrl.device_type.label().to_owned(),
        active_mode,
        led_count: ctrl.leds.len(),
        zones,
        color_summary: summarize_colors(&ctrl.colors),
    }
}

fn summarize_colors(colors: &[Rgb]) -> String {
    let Some(&first) = colors.first() else {
        return "none".to_owned();
    };
    if colors.iter().all(|&c| c == first) {
        first.to_hex()
    } else {
        "mixed".to_owned()
    }
}

fn cmd_list(target: &OpenRgbArgs, json: bool) -> Result<(), String> {
    let mut client = connect(target)?;
    let protocol_version = client.protocol_version();
    let controllers = client.controllers().map_err(|e| e.to_string())?;
    let summaries: Vec<ControllerSummary> = controllers.iter().map(summarize_controller).collect();

    let out = ListOutput {
        host: target.host.clone(),
        port: target.port,
        protocol_version,
        controllers: summaries,
    };

    if json {
        return print_json(&out);
    }

    if out.controllers.is_empty() {
        println!(
            "OpenRGB {}:{} (protocol v{}): no controllers found.",
            out.host, out.port, out.protocol_version
        );
        return Ok(());
    }

    println!(
        "OpenRGB {}:{} (protocol v{}):",
        out.host, out.port, out.protocol_version
    );
    println!(
        "{:<4} {:<14} {:<16} {:>4} {:<8} NAME",
        "IDX", "TYPE", "VENDOR", "LEDS", "COLOR"
    );
    for ctrl in &out.controllers {
        let vendor = if ctrl.vendor.is_empty() {
            "-"
        } else {
            ctrl.vendor.as_str()
        };
        println!(
            "{:<4} {:<14} {:<16} {:>4} {:<8} {}",
            ctrl.index, ctrl.device_type, vendor, ctrl.led_count, ctrl.color_summary, ctrl.name
        );
    }
    Ok(())
}

fn cmd_colors(target: &OpenRgbArgs, index: u32, json: bool) -> Result<(), String> {
    let mut client = connect(target)?;
    let protocol_version = client.protocol_version();
    let ctrl = fetch_checked_controller(&mut client, index)?;

    let mut leds = Vec::with_capacity(ctrl.colors.len());
    for (i, &rgb) in ctrl.colors.iter().enumerate() {
        let name = ctrl
            .leds
            .get(i)
            .map(|led| led.name.clone())
            .unwrap_or_else(|| format!("LED {i}"));
        leds.push(LedColorEntry {
            index: i,
            name,
            hex: rgb.to_hex(),
            rgb,
        });
    }

    let out = ColorsOutput {
        host: target.host.clone(),
        port: target.port,
        protocol_version,
        index: ctrl.index,
        name: ctrl.name,
        vendor: ctrl.vendor,
        device_type: ctrl.device_type.label().to_owned(),
        color_summary: summarize_colors(&ctrl.colors),
        leds,
    };

    if json {
        return print_json(&out);
    }

    println!(
        "Controller {} ({}, {}): {} LED(s), color={}",
        out.index,
        out.name,
        out.device_type,
        out.leds.len(),
        out.color_summary
    );
    for led in &out.leds {
        println!("  [{:>3}] {:<8} {}", led.index, led.hex, led.name);
    }
    Ok(())
}

fn cmd_set_color(
    target: &OpenRgbArgs,
    index: u32,
    color: Rgb,
    state_file: &Path,
    restore_after_ms: Option<u64>,
    json: bool,
) -> Result<(), String> {
    let mut client = connect(target)?;
    let protocol_version = client.protocol_version();
    let ctrl = fetch_checked_controller(&mut client, index)?;

    let led_count = ctrl.leds.len();
    if led_count == 0 {
        return Err(format!(
            "controller {index} ({}) reports 0 LEDs; nothing to set",
            ctrl.name
        ));
    }
    if restore_after_ms.is_some() && ctrl.colors.len() != led_count {
        return Err(format!(
            "controller {index} ({}) reported {} colors for {led_count} LEDs; \
             refusing timed restore",
            ctrl.name,
            ctrl.colors.len()
        ));
    }

    // 1. Persist and fsync the original colors BEFORE sending any write.
    let original_hex: Vec<String> = ctrl.colors.iter().map(|c| c.to_hex()).collect();
    let state = OpenRgbStateFile {
        host: target.host.clone(),
        port: target.port,
        index,
        controller_name: ctrl.name.clone(),
        colors: original_hex,
    };
    write_and_fsync_state_file(state_file, &state)?;

    // 2. Write target color to every LED.
    let target_colors = vec![color; led_count];
    client
        .set_controller_colors(index, &target_colors)
        .map_err(|e| {
            format!(
                "failed to set color {} on controller {index}: {e}\nstate file preserved at: {}",
                color.to_hex(),
                state_file.display()
            )
        })?;

    // 3. Read back after set (still attempt restore if timed restore was requested).
    let after_set_res = client
        .controller(index)
        .map(|updated| updated.colors)
        .map_err(|e| e.to_string());

    // 4. Optional timed restore.
    let (restored, after_restore_colors) = if let Some(delay_ms) = restore_after_ms {
        thread::sleep(Duration::from_millis(delay_ms));
        if let Err(err) = client.set_controller_colors(index, &ctrl.colors) {
            return Err(format!(
                "failed to restore original colors on controller {index}: {err}\n\
                 state file preserved at: {}",
                state_file.display()
            ));
        }
        let read_back = client.controller(index).map_err(|err| {
            format!(
                "failed to read back controller {index} after restore: {err}\n\
                 state file preserved at: {}",
                state_file.display()
            )
        })?;
        (true, Some(read_back.colors))
    } else {
        (false, None)
    };

    let after_set_colors = after_set_res.map_err(|e| {
        if restored {
            format!(
                "original colors were restored on controller {index}, \
                 but read-back after set failed: {e}"
            )
        } else {
            format!(
                "color was written to controller {index}, but read-back failed: {e}\n\
                 state file preserved at: {}",
                state_file.display()
            )
        }
    })?;

    let out = SetColorOutput {
        host: target.host.clone(),
        port: target.port,
        protocol_version,
        index,
        name: ctrl.name,
        state_file: state_file.display().to_string(),
        led_count,
        original_summary: summarize_colors(&ctrl.colors),
        set_to: color.to_hex(),
        after_set_summary: summarize_colors(&after_set_colors),
        after_set: after_set_colors.iter().map(|c| c.to_hex()).collect(),
        restored,
        after_restore_summary: after_restore_colors.as_deref().map(summarize_colors),
        after_restore: after_restore_colors
            .as_ref()
            .map(|cols| cols.iter().map(|c| c.to_hex()).collect()),
    };

    if json {
        return print_json(&out);
    }

    println!(
        "OpenRGB controller {} ({}, {} LEDs) [state file: {}]:",
        out.index, out.name, out.led_count, out.state_file
    );
    println!("  original:      {}", out.original_summary);
    println!("  set_to:        {}", out.set_to);
    println!("  after_set:     {}", out.after_set_summary);
    if let Some(after_restore) = &out.after_restore_summary {
        println!("  after_restore: {after_restore}");
    }
    Ok(())
}

fn cmd_profiles(target: &OpenRgbArgs, json: bool) -> Result<(), String> {
    let mut client = connect(target)?;
    let protocol_version = client.protocol_version();
    let profiles = client.profile_list().map_err(|e| e.to_string())?;

    let out = ProfilesOutput {
        host: target.host.clone(),
        port: target.port,
        protocol_version,
        profiles,
    };

    if json {
        return print_json(&out);
    }

    if out.profiles.is_empty() {
        println!("No OpenRGB profiles found.");
        return Ok(());
    }

    println!("OpenRGB profiles ({}):", out.profiles.len());
    for name in &out.profiles {
        println!("  {name}");
    }
    Ok(())
}

fn cmd_load_profile(target: &OpenRgbArgs, name: &str, json: bool) -> Result<(), String> {
    let mut client = connect(target)?;
    let protocol_version = client.protocol_version();
    client.load_profile(name).map_err(|e| e.to_string())?;

    let out = LoadProfileOutput {
        host: target.host.clone(),
        port: target.port,
        protocol_version,
        profile: name.to_owned(),
    };

    if json {
        return print_json(&out);
    }

    println!("Loaded OpenRGB profile '{}'.", out.profile);
    Ok(())
}

fn write_and_fsync_state_file(path: &Path, state: &OpenRgbStateFile) -> Result<(), String> {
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

fn parse_rgb_hex(input: &str) -> Result<Rgb, String> {
    Rgb::from_hex(input).map_err(|e| e.to_string())
}

fn print_json<T: Serialize>(value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| format!("JSON serialization failed: {e}"))?;
    println!("{text}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;
    use crate::{Cli, Command};

    #[test]
    fn parses_all_openrgb_cli_subcommands() {
        let parsed_list = Cli::try_parse_from(["sbprobe", "openrgb", "list"]).unwrap();
        match parsed_list.command {
            Command::Openrgb {
                target,
                command: OpenRgbCommand::List,
            } => {
                assert_eq!(target.host, "127.0.0.1");
                assert_eq!(target.port, 6742);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let parsed_custom = Cli::try_parse_from([
            "sbprobe",
            "openrgb",
            "colors",
            "2",
            "--host",
            "127.0.0.2",
            "--port",
            "6743",
            "--json",
        ])
        .unwrap();
        assert!(parsed_custom.json);
        match parsed_custom.command {
            Command::Openrgb {
                target,
                command: OpenRgbCommand::Colors { index },
            } => {
                assert_eq!(target.host, "127.0.0.2");
                assert_eq!(target.port, 6743);
                assert_eq!(index, 2);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let parsed_set = Cli::try_parse_from([
            "sbprobe",
            "openrgb",
            "set-color",
            "1",
            "2f6fdf",
            "--state-file",
            "rgb.json",
            "--restore-after-ms",
            "1200",
        ])
        .unwrap();
        match parsed_set.command {
            Command::Openrgb {
                command:
                    OpenRgbCommand::SetColor {
                        index,
                        color,
                        state_file,
                        restore_after_ms,
                    },
                ..
            } => {
                assert_eq!(index, 1);
                assert_eq!(color, Rgb::new(0x2F, 0x6F, 0xDF));
                assert_eq!(state_file, PathBuf::from("rgb.json"));
                assert_eq!(restore_after_ms, Some(1200));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        assert!(
            Cli::try_parse_from([
                "sbprobe",
                "openrgb",
                "set-color",
                "0",
                "#FF00AA",
                "--state-file",
                "rgb.json",
            ])
            .is_ok()
        );
        assert!(Cli::try_parse_from(["sbprobe", "openrgb", "profiles"]).is_ok());
        assert!(Cli::try_parse_from(["sbprobe", "openrgb", "load-profile", "Night"]).is_ok());
        assert!(
            Cli::try_parse_from([
                "sbprobe",
                "openrgb",
                "--host",
                "localhost",
                "--port",
                "7000",
                "profiles",
            ])
            .is_ok()
        );
    }

    #[test]
    fn summarizes_uniform_mixed_and_empty_colors() {
        assert_eq!(summarize_colors(&[]), "none");
        assert_eq!(
            summarize_colors(&[Rgb::new(0x10, 0x20, 0x30), Rgb::new(0x10, 0x20, 0x30)]),
            "#102030"
        );
        assert_eq!(
            summarize_colors(&[Rgb::new(0x10, 0x20, 0x30), Rgb::new(0x10, 0x20, 0x31)]),
            "mixed"
        );
    }

    #[test]
    fn state_file_round_trips_without_serial_field() {
        let state = OpenRgbStateFile {
            host: "127.0.0.1".to_owned(),
            port: 6742,
            index: 0,
            controller_name: "Demo Keyboard".to_owned(),
            colors: vec!["#FF0000".to_owned(), "#00FF00".to_owned()],
        };
        let encoded = serde_json::to_string(&state).unwrap();
        assert!(!encoded.contains("serial"));
        let decoded: OpenRgbStateFile = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, state);
    }
}
