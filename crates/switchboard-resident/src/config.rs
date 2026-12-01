//! Configuration loading, pure hotkey string parsing, and tray tooltip formatting
//! for `switchboard-resident`.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use switchboard_core::ddc::{self, AdjustReport};

/// Win32 `RegisterHotKey` modifier flags (`WinUser.h`).
pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;
pub const MOD_NOREPEAT: u32 = 0x4000;

/// Win32 virtual-key codes (`WinUser.h`).
pub const VK_PRIOR: u32 = 0x21;
pub const VK_NEXT: u32 = 0x22;
pub const VK_LEFT: u32 = 0x25;
pub const VK_UP: u32 = 0x26;
pub const VK_RIGHT: u32 = 0x27;
pub const VK_DOWN: u32 = 0x28;
pub const VK_F1: u32 = 0x70;

/// Maximum UTF-16 code units in `NOTIFYICONDATAW::szTip` excluding the trailing NUL.
pub const TOOLTIP_MAX_UNITS: usize = 127;

/// Allowed resident hotkey actions.
///
/// Input source (`0x60`) and power mode (`0xD6`) are intentionally absent so the
/// resident can never issue unsafe VCP writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HotkeyAction {
    Brightness,
    Contrast,
}

impl HotkeyAction {
    pub fn vcp_code(self) -> u8 {
        match self {
            Self::Brightness => ddc::VCP_BRIGHTNESS,
            Self::Contrast => ddc::VCP_CONTRAST,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Brightness => "Brightness",
            Self::Contrast => "Contrast",
        }
    }
}

/// One hotkey binding in `%APPDATA%\Switchboard\resident.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyEntry {
    pub keys: String,
    pub action: HotkeyAction,
    pub delta: i32,
}

/// Top-level JSON configuration file for `switchboard-resident`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResidentConfig {
    pub hotkeys: Vec<HotkeyEntry>,
}

/// Parsed Win32 modifier mask and virtual-key code from a hotkey string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedHotkey {
    pub modifiers: u32,
    pub vk: u32,
}

impl ParsedHotkey {
    /// Return the `fsModifiers` value to pass to `RegisterHotKey` (always includes `MOD_NOREPEAT`).
    pub fn registration_modifiers(self) -> u32 {
        self.modifiers | MOD_NOREPEAT
    }
}

/// Validated hotkey binding ready for `RegisterHotKey`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedHotkey {
    pub id: i32,
    pub keys: String,
    pub parsed: ParsedHotkey,
    pub action: HotkeyAction,
    pub delta: i32,
}

/// Result of loading and validating the resident configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedConfig {
    pub hotkeys: Vec<ResolvedHotkey>,
    pub warnings: Vec<String>,
}

/// Default hotkey bindings used when `resident.json` does not exist.
pub fn default_config() -> ResidentConfig {
    ResidentConfig {
        hotkeys: vec![
            HotkeyEntry {
                keys: "Ctrl+Alt+Up".to_owned(),
                action: HotkeyAction::Brightness,
                delta: 10,
            },
            HotkeyEntry {
                keys: "Ctrl+Alt+Down".to_owned(),
                action: HotkeyAction::Brightness,
                delta: -10,
            },
            HotkeyEntry {
                keys: "Ctrl+Alt+Shift+Up".to_owned(),
                action: HotkeyAction::Brightness,
                delta: 2,
            },
            HotkeyEntry {
                keys: "Ctrl+Alt+Shift+Down".to_owned(),
                action: HotkeyAction::Brightness,
                delta: -2,
            },
        ],
    }
}

/// Build `<roaming_appdata>\Switchboard\resident.json`.
pub fn config_path_from_appdata_dir(appdata_dir: &Path) -> PathBuf {
    appdata_dir.join("Switchboard").join("resident.json")
}

/// Load `resident.json` read-only from `path` (if provided).
///
/// A missing file silently yields [`default_config`] and is never created.
/// Read or JSON parse failures fall back to [`default_config`] with a warning
/// so the resident still runs and reports the issue in its tray tooltip.
pub fn load_config_from_path(path: Option<&Path>) -> LoadedConfig {
    let mut warnings = Vec::new();
    let config = match path {
        None => default_config(),
        Some(p) => match fs::read_to_string(p) {
            Ok(raw) => match parse_config_str(&raw) {
                Ok(cfg) => cfg,
                Err(err) => {
                    warnings.push(format!("Config invalid ({err}); using defaults"));
                    default_config()
                }
            },
            Err(err) if err.kind() == ErrorKind::NotFound => default_config(),
            Err(err) => {
                warnings.push(format!("Config unreadable ({err}); using defaults"));
                default_config()
            }
        },
    };

    let (hotkeys, parse_warnings) = resolve_hotkeys(&config);
    warnings.extend(parse_warnings);

    LoadedConfig { hotkeys, warnings }
}

/// Parse a `resident.json` document into a [`ResidentConfig`].
pub fn parse_config_str(raw: &str) -> Result<ResidentConfig, String> {
    serde_json::from_str::<ResidentConfig>(raw).map_err(|e| e.to_string())
}

/// Resolve every valid entry in `config` to a 1-based hotkey ID and Win32 key tuple.
pub fn resolve_hotkeys(config: &ResidentConfig) -> (Vec<ResolvedHotkey>, Vec<String>) {
    let mut resolved = Vec::with_capacity(config.hotkeys.len());
    let mut warnings = Vec::new();

    for entry in &config.hotkeys {
        match parse_hotkey(&entry.keys) {
            Ok(parsed) => {
                let Ok(id) = i32::try_from(resolved.len() + 1) else {
                    warnings.push("Too many hotkeys configured".to_owned());
                    break;
                };
                resolved.push(ResolvedHotkey {
                    id,
                    keys: entry.keys.clone(),
                    parsed,
                    action: entry.action,
                    delta: entry.delta,
                });
            }
            Err(err) => {
                warnings.push(format!("Bad hotkey '{}': {err}", entry.keys));
            }
        }
    }

    (resolved, warnings)
}

/// Parse a hotkey string such as `"Ctrl+Alt+Up"` or `"Win+Shift+F12"`.
///
/// Supported modifiers: `Ctrl` (`Control`), `Alt`, `Shift`, `Win` (`Super`, `Meta`).
/// Supported keys: `Up`, `Down`, `Left`, `Right`, `PageUp` (`PgUp`), `PageDown`
/// (`PgDn`/`PgDown`), `F1`–`F24`, `A`–`Z`, and `0`–`9`.
/// Requires at least one modifier and exactly one non-modifier key.
pub fn parse_hotkey(input: &str) -> Result<ParsedHotkey, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("hotkey string is empty".to_owned());
    }

    let mut modifiers: u32 = 0;
    let mut vk: Option<u32> = None;

    for raw_part in trimmed.split('+') {
        let part = raw_part.trim();
        if part.is_empty() {
            return Err(format!("empty key segment in '{input}'"));
        }

        let lower = part.to_ascii_lowercase();
        let modifier_bit = match lower.as_str() {
            "ctrl" | "control" => Some(MOD_CONTROL),
            "alt" => Some(MOD_ALT),
            "shift" => Some(MOD_SHIFT),
            "win" | "super" | "meta" => Some(MOD_WIN),
            _ => None,
        };

        if let Some(bit) = modifier_bit {
            if (modifiers & bit) != 0 {
                return Err(format!("duplicate modifier '{part}' in '{input}'"));
            }
            modifiers |= bit;
            continue;
        }

        let parsed_vk = parse_virtual_key(&lower)
            .ok_or_else(|| format!("unsupported key '{part}' in '{input}'"))?;
        if vk.is_some() {
            return Err(format!("multiple keys specified in '{input}'"));
        }
        vk = Some(parsed_vk);
    }

    if modifiers == 0 {
        return Err(format!(
            "hotkey '{input}' must include at least one modifier (Ctrl, Alt, Shift, Win)"
        ));
    }

    let vk = vk.ok_or_else(|| format!("hotkey '{input}' is missing a key"))?;
    Ok(ParsedHotkey { modifiers, vk })
}

fn parse_virtual_key(lower: &str) -> Option<u32> {
    match lower {
        "up" => return Some(VK_UP),
        "down" => return Some(VK_DOWN),
        "left" => return Some(VK_LEFT),
        "right" => return Some(VK_RIGHT),
        "pageup" | "pgup" | "page_up" | "page-up" => return Some(VK_PRIOR),
        "pagedown" | "pgdn" | "pgdown" | "page_down" | "page-down" => return Some(VK_NEXT),
        _ => {}
    }

    if let Some(rest) = lower
        .strip_prefix('f')
        .filter(|r| !r.is_empty() && !r.starts_with('0') && r.bytes().all(|b| b.is_ascii_digit()))
    {
        let num = rest.parse::<u32>().ok()?;
        if (1..=24).contains(&num) {
            return Some(VK_F1 + (num - 1));
        }
        return None;
    }

    let bytes = lower.as_bytes();
    if bytes.len() == 1 {
        let b = bytes[0];
        if b.is_ascii_lowercase() {
            return Some(u32::from(b.to_ascii_uppercase()));
        }
        if b.is_ascii_digit() {
            return Some(u32::from(b));
        }
    }

    None
}

/// Format a compact summary of an [`AdjustReport`] for the tray tooltip.
///
/// Example: `"Brightness: LG ULTRAGEAR 50, DELL S2715H 80"`.
pub fn format_action_summary(action: HotkeyAction, report: &AdjustReport) -> String {
    let label = action.label();
    if report.monitors.is_empty() && report.skipped.is_empty() {
        return format!("{label}: no monitors");
    }

    let mut parts: Vec<String> = report
        .monitors
        .iter()
        .map(|m| {
            if m.error.is_some() {
                format!("{} err", m.name)
            } else {
                format!("{} {}", m.name, m.after)
            }
        })
        .collect();

    if !report.skipped.is_empty() {
        let skipped_note = format!("{} skipped", report.skipped.len());
        if parts.is_empty() {
            parts.push(skipped_note);
        } else {
            return format!("{label}: {} ({skipped_note})", parts.join(", "));
        }
    }

    format!("{label}: {}", parts.join(", "))
}

/// Compose the full tray tooltip (`"Switchboard"` plus last action and any notices),
/// truncated safely to fit Win32's 127-UTF-16-unit `NOTIFYICONDATAW::szTip` limit.
pub fn format_tooltip(last_result: Option<&str>, notices: &[String]) -> String {
    let mut text = String::from("Switchboard");
    if let Some(result) = last_result.filter(|s| !s.is_empty()) {
        text.push('\n');
        text.push_str(result);
    }
    if !notices.is_empty() {
        text.push('\n');
        text.push_str(&notices.join("; "));
    }
    truncate_utf16(&text, TOOLTIP_MAX_UNITS)
}

/// Truncate `text` to at most `max_units` UTF-16 code units, appending `"..."` when shortened.
pub fn truncate_utf16(text: &str, max_units: usize) -> String {
    if text.encode_utf16().count() <= max_units {
        return text.to_owned();
    }
    if max_units <= 3 {
        return ".".repeat(max_units);
    }

    let limit = max_units - 3;
    let mut out = String::new();
    let mut units = 0usize;
    for ch in text.chars() {
        let ch_units = ch.len_utf16();
        if units + ch_units > limit {
            break;
        }
        out.push(ch);
        units += ch_units;
    }
    out.push_str("...");
    out
}

/// Encode `text` as UTF-16 into a fixed-size buffer, always NUL-terminated and
/// never splitting a surrogate pair.
pub fn encode_utf16_fixed(dst: &mut [u16], text: &str) {
    dst.fill(0);
    if dst.len() <= 1 {
        return;
    }

    let max_units = dst.len() - 1;
    let mut pos = 0usize;
    for ch in text.chars() {
        let ch_units = ch.len_utf16();
        if pos + ch_units > max_units {
            break;
        }
        let mut buf = [0u16; 2];
        let encoded = ch.encode_utf16(&mut buf);
        dst[pos..pos + ch_units].copy_from_slice(encoded);
        pos += ch_units;
    }
    dst[pos] = 0;
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use switchboard_core::ddc::{MonitorAdjustResult, SkippedMonitor};

    use super::*;

    #[test]
    fn parses_all_supported_modifiers_and_keys() {
        let up = parse_hotkey("Ctrl+Alt+Up").unwrap();
        assert_eq!(up.modifiers, MOD_CONTROL | MOD_ALT);
        assert_eq!(up.vk, VK_UP);
        assert_eq!(
            up.registration_modifiers(),
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT
        );

        let fine = parse_hotkey("  ctrl + alt + shift + down  ").unwrap();
        assert_eq!(fine.modifiers, MOD_CONTROL | MOD_ALT | MOD_SHIFT);
        assert_eq!(fine.vk, VK_DOWN);

        assert_eq!(
            parse_hotkey("Win+Left").unwrap(),
            ParsedHotkey {
                modifiers: MOD_WIN,
                vk: VK_LEFT,
            }
        );
        assert_eq!(
            parse_hotkey("Control+Right").unwrap(),
            ParsedHotkey {
                modifiers: MOD_CONTROL,
                vk: VK_RIGHT,
            }
        );
        assert_eq!(
            parse_hotkey("Alt+PageUp").unwrap(),
            ParsedHotkey {
                modifiers: MOD_ALT,
                vk: VK_PRIOR,
            }
        );
        assert_eq!(
            parse_hotkey("Alt+PageDown").unwrap(),
            ParsedHotkey {
                modifiers: MOD_ALT,
                vk: VK_NEXT,
            }
        );

        for n in 1u32..=24 {
            let spec = format!("Ctrl+F{n}");
            let parsed = parse_hotkey(&spec).unwrap();
            assert_eq!(parsed.modifiers, MOD_CONTROL);
            assert_eq!(parsed.vk, VK_F1 + (n - 1));
        }

        for letter in 'A'..='Z' {
            let spec = format!("Alt+{letter}");
            let parsed = parse_hotkey(&spec).unwrap();
            assert_eq!(parsed.vk, u32::from(letter as u8));
        }

        for digit in '0'..='9' {
            let spec = format!("Win+{digit}");
            let parsed = parse_hotkey(&spec).unwrap();
            assert_eq!(parsed.vk, u32::from(digit as u8));
        }
    }

    #[test]
    fn rejects_invalid_hotkey_strings() {
        for bad in [
            "",
            "   ",
            "Up",
            "A",
            "F1",
            "Ctrl+Alt",
            "Ctrl+Ctrl+Up",
            "Ctrl+Up+Down",
            "Ctrl++Up",
            "+Ctrl+Up",
            "Ctrl+Up+",
            "Ctrl+F0",
            "Ctrl+F25",
            "Ctrl+F01",
            "Ctrl+Space",
            "Meta+Unknown",
        ] {
            assert!(
                parse_hotkey(bad).is_err(),
                "expected '{bad}' to be rejected"
            );
        }
    }

    #[test]
    fn defaults_resolve_cleanly_with_expected_bindings() {
        let cfg = default_config();
        let (hotkeys, warnings) = resolve_hotkeys(&cfg);
        assert!(warnings.is_empty());
        assert_eq!(hotkeys.len(), 4);

        assert_eq!(hotkeys[0].id, 1);
        assert_eq!(hotkeys[0].action, HotkeyAction::Brightness);
        assert_eq!(hotkeys[0].delta, 10);
        assert_eq!(hotkeys[0].parsed.modifiers, MOD_CONTROL | MOD_ALT);
        assert_eq!(hotkeys[0].parsed.vk, VK_UP);

        assert_eq!(hotkeys[1].id, 2);
        assert_eq!(hotkeys[1].delta, -10);
        assert_eq!(hotkeys[1].parsed.vk, VK_DOWN);

        assert_eq!(hotkeys[2].id, 3);
        assert_eq!(hotkeys[2].delta, 2);
        assert_eq!(
            hotkeys[2].parsed.modifiers,
            MOD_CONTROL | MOD_ALT | MOD_SHIFT
        );
        assert_eq!(hotkeys[2].parsed.vk, VK_UP);

        assert_eq!(hotkeys[3].id, 4);
        assert_eq!(hotkeys[3].delta, -2);
        assert_eq!(hotkeys[3].parsed.vk, VK_DOWN);
    }

    #[test]
    fn parses_config_json_and_rejects_disallowed_actions() {
        let raw = r#"{
            "hotkeys": [
                { "keys": "Ctrl+Alt+Up", "action": "brightness", "delta": 10 },
                { "keys": "Ctrl+Alt+PageUp", "action": "contrast", "delta": 5 }
            ]
        }"#;
        let cfg = parse_config_str(raw).unwrap();
        assert_eq!(cfg.hotkeys.len(), 2);
        assert_eq!(cfg.hotkeys[0].action.vcp_code(), ddc::VCP_BRIGHTNESS);
        assert_eq!(cfg.hotkeys[1].action.vcp_code(), ddc::VCP_CONTRAST);

        let bad_action = r#"{
            "hotkeys": [
                { "keys": "Ctrl+Alt+1", "action": "input", "delta": 1 }
            ]
        }"#;
        assert!(parse_config_str(bad_action).is_err());
    }

    #[test]
    fn missing_config_uses_defaults_without_creating_file() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let missing = std::env::temp_dir()
            .join(format!("switchboard-resident-missing-{stamp}"))
            .join("resident.json");

        let loaded = load_config_from_path(Some(&missing));
        assert!(loaded.warnings.is_empty());
        assert_eq!(loaded.hotkeys.len(), 4);
        assert!(!missing.exists());
    }

    #[test]
    fn formats_action_summary_and_tooltip_within_utf16_limit() {
        let report = AdjustReport {
            code: ddc::VCP_BRIGHTNESS,
            delta: 10,
            monitors: vec![
                MonitorAdjustResult {
                    id: "GSM778B-1".to_owned(),
                    name: "LG ULTRAGEAR".to_owned(),
                    before: 40,
                    after: 50,
                    error: None,
                },
                MonitorAdjustResult {
                    id: "DEL40BB-2".to_owned(),
                    name: "DELL S2715H".to_owned(),
                    before: 70,
                    after: 80,
                    error: None,
                },
            ],
            skipped: Vec::new(),
        };

        let summary = format_action_summary(HotkeyAction::Brightness, &report);
        assert_eq!(summary, "Brightness: LG ULTRAGEAR 50, DELL S2715H 80");

        let tip = format_tooltip(Some(&summary), &[]);
        assert_eq!(
            tip,
            "Switchboard\nBrightness: LG ULTRAGEAR 50, DELL S2715H 80"
        );

        let report_with_skip = AdjustReport {
            skipped: vec![SkippedMonitor {
                id: "AOC002A-3".to_owned(),
                name: "AOC 24G2".to_owned(),
                error: "busy".to_owned(),
            }],
            ..report
        };
        assert_eq!(
            format_action_summary(HotkeyAction::Brightness, &report_with_skip),
            "Brightness: LG ULTRAGEAR 50, DELL S2715H 80 (1 skipped)"
        );

        let long_notice = "Hotkey taken: ".to_owned() + &"Ctrl+Alt+Up, ".repeat(20);
        let truncated = format_tooltip(Some(&summary), &[long_notice]);
        assert!(truncated.encode_utf16().count() <= TOOLTIP_MAX_UNITS);
        assert!(truncated.ends_with("..."));

        let mut buf = [0u16; 128];
        encode_utf16_fixed(&mut buf, &truncated);
        assert_eq!(buf[127], 0);
        let decoded_len = buf.iter().position(|&c| c == 0).unwrap();
        assert_eq!(String::from_utf16_lossy(&buf[..decoded_len]), truncated);
    }
}
