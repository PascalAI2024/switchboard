//! Monitor DDC/CI Tauri commands, capabilities parsing, percentage scaling, and
//! Windows resident lifecycle / autostart management.

use std::path::{Path, PathBuf};

use serde::Serialize;
use switchboard_core::CoreError;
use switchboard_core::ddc::{
    self, DdcError, MonitorInfo, SkippedMonitor, VCP_BRIGHTNESS, VCP_CONTRAST, VCP_INPUT_SOURCE,
    VcpValue,
};

/// File name of the companion tray resident executable next to the Switchboard binary.
pub const RESIDENT_EXE_NAME: &str = "switchboard-resident.exe";

/// UI-facing summary of an attached monitor (serial numbers are never included).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MonitorView {
    pub id: String,
    pub name: String,
    pub manufacturer: String,
    pub product_code: u16,
    pub primary: bool,
    pub ddc: bool,
}

impl From<MonitorInfo> for MonitorView {
    fn from(info: MonitorInfo) -> Self {
        Self {
            id: info.id,
            name: info.name,
            manufacturer: info.manufacturer,
            product_code: info.product_code,
            primary: info.primary,
            ddc: info.ddc,
        }
    }
}

/// One selectable input source option for VCP `0x60`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InputOptionView {
    pub value: u16,
    pub label: String,
}

/// Current readable state of a single monitor.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MonitorState {
    pub brightness: Option<VcpValue>,
    pub contrast: Option<VcpValue>,
    pub input: Option<VcpValue>,
    pub input_options: Vec<InputOptionView>,
}

/// Result for one monitor after an all-monitors percentage write.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MonitorSetResult {
    pub id: String,
    pub name: String,
    pub current: u16,
    pub max: u16,
}

/// Aggregate result returned by `set_all_monitors`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SetAllMonitorsResult {
    pub results: Vec<MonitorSetResult>,
    pub skipped: Vec<SkippedMonitor>,
}

/// Status of the optional `switchboard-resident` tray process.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ResidentStatus {
    pub installed: bool,
    pub running: bool,
    pub autostart: bool,
}

/// Return `Ok(())` only for VCP codes writable from the monitor UI (`0x10`, `0x12`, `0x60`).
pub fn validate_ui_vcp_code(code: u8) -> Result<(), String> {
    if matches!(code, VCP_BRIGHTNESS | VCP_CONTRAST | VCP_INPUT_SOURCE) {
        Ok(())
    } else {
        Err(format!(
            "VCP code 0x{code:02X} is not writable from the UI \
             (only 0x10 brightness, 0x12 contrast, and 0x60 input source are permitted)"
        ))
    }
}

/// Validate arguments for `set_all_monitors` before any hardware I/O.
pub fn validate_set_all_args(code: u8, percent: u16) -> Result<(), String> {
    if !ddc::is_adjustable_code(code) {
        return Err(format!(
            "VCP code 0x{code:02X} is not allowed for set_all_monitors \
             (only 0x10 brightness and 0x12 contrast are permitted)"
        ));
    }
    if percent > 100 {
        return Err(format!(
            "percentage value {percent} is out of range (expected 0..=100)"
        ));
    }
    Ok(())
}

/// Scale a `0..=100` percentage to a monitor's `0..=max` VCP range using rounded integer math.
pub fn scale_percent_to_max(percent: u16, max: u16) -> u16 {
    if max == 0 || percent == 0 {
        return 0;
    }
    let clamped = percent.min(100);
    if clamped == 100 {
        return max;
    }
    ((u32::from(clamped) * u32::from(max) + 50) / 100) as u16
}

/// Format a human-readable label for a VCP `0x60` input source value.
pub fn format_input_source_label(value: u16) -> String {
    match ddc::input_source_name(value) {
        Some(name) => name.to_owned(),
        None => format!("Input 0x{value:02X}"),
    }
}

/// Parse VCP `0x60` (input source) values from an MCCS DDC/CI capabilities string.
///
/// When a `vcp(...)` block is present, only that block is scanned so unrelated sections
/// cannot match. Values are parsed as hexadecimal and deduplicated while preserving order.
pub fn parse_input_source_codes(caps: &str) -> Vec<u16> {
    match extract_vcp_section(caps) {
        Some(vcp_body) => parse_vcp_60_in_slice(vcp_body),
        None => parse_vcp_60_in_slice(caps),
    }
}

/// Build the UI's input source dropdown options from optional capabilities and current input.
///
/// Uses the capabilities string's `60(...)` list when present (appending the current input if
/// omitted by the monitor), otherwise returns only the current input when known.
pub fn build_input_options(
    caps: Option<&str>,
    current_input: Option<VcpValue>,
) -> Vec<InputOptionView> {
    let mut values = caps.map(parse_input_source_codes).unwrap_or_default();
    if let Some(cur) = current_input.filter(|c| !values.contains(&c.current)) {
        values.push(cur.current);
    }
    values
        .into_iter()
        .map(|value| InputOptionView {
            value,
            label: format_input_source_label(value),
        })
        .collect()
}

/// Resolve the sibling `switchboard-resident.exe` path from the main executable path.
pub fn resident_exe_path_from(current_exe: &Path) -> Option<PathBuf> {
    current_exe.parent().map(|dir| dir.join(RESIDENT_EXE_NAME))
}

/// Format the quoted command line stored in `HKCU\...\Run\SwitchboardResident`.
pub fn format_autostart_command(exe_path: &Path) -> String {
    format!("\"{}\"", exe_path.display())
}

fn extract_vcp_section(caps: &str) -> Option<&str> {
    let bytes = caps.as_bytes();
    let mut i = 0;

    while i + 3 < bytes.len() {
        let is_vcp = bytes[i].eq_ignore_ascii_case(&b'v')
            && bytes[i + 1].eq_ignore_ascii_case(&b'c')
            && bytes[i + 2].eq_ignore_ascii_case(&b'p');
        let boundary_before =
            i == 0 || (!bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_');

        if is_vcp && boundary_before {
            let mut open = i + 3;
            while open < bytes.len() && bytes[open].is_ascii_whitespace() {
                open += 1;
            }
            if open < bytes.len() && bytes[open] == b'(' {
                let end = skip_paren_group(bytes, open);
                let inner_end = if end > open + 1 && bytes[end - 1] == b')' {
                    end - 1
                } else {
                    end
                };
                return Some(&caps[open + 1..inner_end]);
            }
        }
        i += 1;
    }

    None
}

fn parse_vcp_60_in_slice(slice: &str) -> Vec<u16> {
    let bytes = slice.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        if bytes[i] == b'(' {
            i = skip_paren_group(bytes, i);
            continue;
        }
        if bytes[i] == b')' {
            i += 1;
            continue;
        }

        let start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'('
            && bytes[i] != b')'
        {
            i += 1;
        }
        let token = &slice[start..i];

        let mut next = i;
        while next < bytes.len() && bytes[next].is_ascii_whitespace() {
            next += 1;
        }

        if next < bytes.len() && bytes[next] == b'(' {
            let group_end = skip_paren_group(bytes, next);
            let inner_end = if group_end > next + 1 && bytes[group_end - 1] == b')' {
                group_end - 1
            } else {
                group_end
            };
            if is_vcp_60_token(token) {
                return parse_hex_value_list(&slice[next + 1..inner_end]);
            }
            i = group_end;
        } else {
            i = next;
        }
    }

    Vec::new()
}

fn skip_paren_group(bytes: &[u8], open_idx: usize) -> usize {
    let mut depth: usize = 0;
    let mut i = open_idx;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

fn is_vcp_60_token(token: &str) -> bool {
    let hex = token
        .strip_prefix("0x")
        .or_else(|| token.strip_prefix("0X"))
        .unwrap_or(token);
    u16::from_str_radix(hex, 16) == Ok(u16::from(VCP_INPUT_SOURCE))
}

fn parse_hex_value_list(inner: &str) -> Vec<u16> {
    let mut out = Vec::new();
    for raw in inner.split_whitespace() {
        let hex = raw
            .strip_prefix("0x")
            .or_else(|| raw.strip_prefix("0X"))
            .unwrap_or(raw);
        let parsed = u16::from_str_radix(hex, 16).ok();
        if let Some(val) = parsed.filter(|v| !out.contains(v)) {
            out.push(val);
        }
    }
    out
}

fn list_monitors_blocking() -> Result<Vec<MonitorView>, String> {
    let monitors = ddc::list_monitors().map_err(|err| err.to_string())?;
    Ok(monitors.into_iter().map(MonitorView::from).collect())
}

fn read_vcp_optional(id: &str, code: u8) -> Result<Option<VcpValue>, String> {
    match ddc::get_vcp(id, code) {
        Ok(val) => Ok(Some(val)),
        Err(CoreError::Ddc(DdcError::MonitorNotFound(msg))) => {
            Err(DdcError::MonitorNotFound(msg).to_string())
        }
        Err(CoreError::Unsupported(msg)) => Err(CoreError::Unsupported(msg).to_string()),
        Err(_) => Ok(None),
    }
}

fn read_monitor_blocking(id: &str) -> Result<MonitorState, String> {
    let brightness = read_vcp_optional(id, VCP_BRIGHTNESS)?;
    let contrast = read_vcp_optional(id, VCP_CONTRAST)?;
    let input = read_vcp_optional(id, VCP_INPUT_SOURCE)?;
    let caps = match ddc::capabilities(id) {
        Ok(text) => text,
        Err(CoreError::Ddc(DdcError::MonitorNotFound(msg))) => {
            return Err(DdcError::MonitorNotFound(msg).to_string());
        }
        Err(_) => None,
    };

    let input_options = build_input_options(caps.as_deref(), input);
    Ok(MonitorState {
        brightness,
        contrast,
        input,
        input_options,
    })
}

fn set_monitor_vcp_blocking(
    id: &str,
    code: u8,
    value: u16,
    allow_input_switch: bool,
) -> Result<VcpValue, String> {
    validate_ui_vcp_code(code)?;
    ddc::set_vcp_checked(id, code, value, allow_input_switch).map_err(|err| err.to_string())?;
    ddc::get_vcp(id, code).map_err(|err| err.to_string())
}

fn set_all_monitors_blocking(code: u8, value: u16) -> Result<SetAllMonitorsResult, String> {
    set_all_monitors_with(code, value, ddc::list_monitors, ddc::get_vcp, |id, c, v| {
        ddc::set_vcp_checked(id, c, v, false)
    })
}

fn set_all_monitors_with<L, G, S>(
    code: u8,
    value: u16,
    list_fn: L,
    mut get_fn: G,
    mut set_fn: S,
) -> Result<SetAllMonitorsResult, String>
where
    L: FnOnce() -> Result<Vec<MonitorInfo>, CoreError>,
    G: FnMut(&str, u8) -> Result<VcpValue, CoreError>,
    S: FnMut(&str, u8, u16) -> Result<(), CoreError>,
{
    validate_set_all_args(code, value)?;
    let monitors = list_fn().map_err(|err| err.to_string())?;

    let mut results = Vec::new();
    let mut skipped = Vec::new();

    for monitor in monitors {
        let reading = match get_fn(&monitor.id, code) {
            Ok(val) => val,
            Err(err) => {
                skipped.push(SkippedMonitor {
                    id: monitor.id,
                    name: monitor.name,
                    error: err.to_string(),
                });
                continue;
            }
        };

        let target = scale_percent_to_max(value, reading.max);
        if let Err(err) = set_fn(&monitor.id, code, target) {
            skipped.push(SkippedMonitor {
                id: monitor.id,
                name: monitor.name,
                error: err.to_string(),
            });
            continue;
        }

        let confirmed = get_fn(&monitor.id, code).unwrap_or(VcpValue {
            current: target,
            max: reading.max,
        });
        results.push(MonitorSetResult {
            id: monitor.id,
            name: monitor.name,
            current: confirmed.current,
            max: confirmed.max,
        });
    }

    Ok(SetAllMonitorsResult { results, skipped })
}

#[tauri::command]
pub async fn list_monitors() -> Result<Vec<MonitorView>, String> {
    tauri::async_runtime::spawn_blocking(list_monitors_blocking)
        .await
        .map_err(|err| format!("monitor listing task failed: {err}"))?
}

#[tauri::command]
pub async fn read_monitor(id: String) -> Result<MonitorState, String> {
    tauri::async_runtime::spawn_blocking(move || read_monitor_blocking(&id))
        .await
        .map_err(|err| format!("monitor read task failed: {err}"))?
}

#[tauri::command]
pub async fn set_monitor_vcp(
    id: String,
    code: u8,
    value: u16,
    allow_input_switch: bool,
) -> Result<VcpValue, String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_monitor_vcp_blocking(&id, code, value, allow_input_switch)
    })
    .await
    .map_err(|err| format!("monitor write task failed: {err}"))?
}

#[tauri::command]
pub async fn set_all_monitors(code: u8, value: u16) -> Result<SetAllMonitorsResult, String> {
    tauri::async_runtime::spawn_blocking(move || set_all_monitors_blocking(code, value))
        .await
        .map_err(|err| format!("all-monitors write task failed: {err}"))?
}

#[tauri::command]
pub async fn resident_status() -> Result<ResidentStatus, String> {
    tauri::async_runtime::spawn_blocking(resident_status_blocking)
        .await
        .map_err(|err| format!("resident status task failed: {err}"))?
}

#[tauri::command]
pub async fn start_resident() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(start_resident_blocking)
        .await
        .map_err(|err| format!("resident start task failed: {err}"))?
}

#[tauri::command]
pub async fn stop_resident() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(stop_resident_blocking)
        .await
        .map_err(|err| format!("resident stop task failed: {err}"))?
}

#[tauri::command]
pub async fn set_resident_autostart(enabled: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || set_resident_autostart_blocking(enabled))
        .await
        .map_err(|err| format!("resident autostart task failed: {err}"))?
}

#[cfg(windows)]
fn resident_status_blocking() -> Result<ResidentStatus, String> {
    win32_resident::resident_status()
}

#[cfg(windows)]
fn start_resident_blocking() -> Result<(), String> {
    win32_resident::start_resident()
}

#[cfg(windows)]
fn stop_resident_blocking() -> Result<(), String> {
    win32_resident::stop_resident()
}

#[cfg(windows)]
fn set_resident_autostart_blocking(enabled: bool) -> Result<(), String> {
    win32_resident::set_resident_autostart(enabled)
}

#[cfg(not(windows))]
fn resident_status_blocking() -> Result<ResidentStatus, String> {
    Ok(ResidentStatus {
        installed: false,
        running: false,
        autostart: false,
    })
}

#[cfg(not(windows))]
fn start_resident_blocking() -> Result<(), String> {
    Err("Switchboard resident is only supported on Windows".to_owned())
}

#[cfg(not(windows))]
fn stop_resident_blocking() -> Result<(), String> {
    Err("Switchboard resident is only supported on Windows".to_owned())
}

#[cfg(not(windows))]
fn set_resident_autostart_blocking(_enabled: bool) -> Result<(), String> {
    Err("Switchboard resident is only supported on Windows".to_owned())
}

#[cfg(windows)]
mod win32_resident {
    use std::ffi::c_void;
    use std::io;
    use std::mem;
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::ptr;
    use std::thread;
    use std::time::{Duration, Instant};

    use super::{
        RESIDENT_EXE_NAME, ResidentStatus, format_autostart_command, resident_exe_path_from,
    };

    type Handle = *mut c_void;
    type Hwnd = *mut c_void;
    type HKey = *mut c_void;

    const RESIDENT_MUTEX_NAME: &str = "Local\\SwitchboardResidentMutex";
    const RESIDENT_WINDOW_CLASS: &str = "SwitchboardResidentWindow";
    const AUTOSTART_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const AUTOSTART_VALUE_NAME: &str = "SwitchboardResident";

    /// `((HWND)-3)` from Windows SDK `WinUser.h`.
    const HWND_MESSAGE: Hwnd = ptr::without_provenance_mut((-3isize) as usize);

    /// `((HKEY)(ULONG_PTR)((LONG)0x80000001))` from Windows SDK `winreg.h`.
    const HKEY_CURRENT_USER: HKey =
        ptr::without_provenance_mut((0x8000_0001u32 as i32 as isize) as usize);

    const SYNCHRONIZE: u32 = 0x0010_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const WM_CLOSE: u32 = 0x0010;

    const ERROR_SUCCESS: i32 = 0;
    const ERROR_FILE_NOT_FOUND: i32 = 2;
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;
    const REG_SZ: u32 = 1;
    const KEY_SET_VALUE: u32 = 0x0002;

    const MAX_MESSAGE_WINDOWS: usize = 10_000;
    const STATE_SETTLE_TIMEOUT: Duration = Duration::from_millis(1000);
    const STATE_SETTLE_STEP: Duration = Duration::from_millis(25);

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenMutexW(desired_access: u32, inherit_handle: i32, lp_name: *const u16) -> Handle;

        fn CloseHandle(h_object: Handle) -> i32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn FindWindowExW(
            h_wnd_parent: Hwnd,
            h_wnd_child_after: Hwnd,
            lpsz_class: *const u16,
            lpsz_window: *const u16,
        ) -> Hwnd;

        fn GetClassNameW(h_wnd: Hwnd, lp_class_name: *mut u16, n_max_count: i32) -> i32;

        fn PostMessageW(h_wnd: Hwnd, msg: u32, w_param: usize, l_param: isize) -> i32;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(
            hkey: HKey,
            lp_sub_key: *const u16,
            lp_value: *const u16,
            dw_flags: u32,
            pdw_type: *mut u32,
            pv_data: *mut c_void,
            pcb_data: *mut u32,
        ) -> i32;

        fn RegCreateKeyExW(
            h_key: HKey,
            lp_sub_key: *const u16,
            reserved: u32,
            lp_class: *const u16,
            dw_options: u32,
            sam_desired: u32,
            lp_security_attributes: *const c_void,
            phk_result: *mut HKey,
            lpdw_disposition: *mut u32,
        ) -> i32;

        fn RegOpenKeyExW(
            h_key: HKey,
            lp_sub_key: *const u16,
            ul_options: u32,
            sam_desired: u32,
            phk_result: *mut HKey,
        ) -> i32;

        fn RegSetValueExW(
            h_key: HKey,
            lp_value_name: *const u16,
            reserved: u32,
            dw_type: u32,
            lp_data: *const u8,
            cb_data: u32,
        ) -> i32;

        fn RegDeleteValueW(h_key: HKey, lp_value_name: *const u16) -> i32;

        fn RegCloseKey(h_key: HKey) -> i32;
    }

    struct RegKeyGuard(HKey);

    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    RegCloseKey(self.0);
                }
            }
        }
    }

    fn resident_exe_path() -> Result<PathBuf, String> {
        let current = std::env::current_exe()
            .map_err(|err| format!("failed to locate current executable: {err}"))?;
        resident_exe_path_from(&current)
            .ok_or_else(|| "current executable has no parent directory".to_owned())
    }

    pub(super) fn resident_status() -> Result<ResidentStatus, String> {
        let installed = resident_exe_path().is_ok_and(|path| path.is_file());
        let running = is_resident_running();
        let autostart = read_autostart_enabled();
        Ok(ResidentStatus {
            installed,
            running,
            autostart,
        })
    }

    pub(super) fn start_resident() -> Result<(), String> {
        let exe_path = resident_exe_path()?;
        if !exe_path.is_file() {
            return Err(format!(
                "{RESIDENT_EXE_NAME} is not installed with this build ({})",
                exe_path.display()
            ));
        }

        if is_resident_running() {
            return Ok(());
        }

        Command::new(&exe_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
            .spawn()
            .map_err(|err| format!("failed to start {}: {err}", exe_path.display()))?;

        wait_for_running_state(true);
        Ok(())
    }

    pub(super) fn stop_resident() -> Result<(), String> {
        let mut prev: Hwnd = ptr::null_mut();
        let mut buf = [0u16; 256];
        let mut posted = false;

        for _ in 0..MAX_MESSAGE_WINDOWS {
            let hwnd = unsafe { FindWindowExW(HWND_MESSAGE, prev, ptr::null(), ptr::null()) };
            if hwnd.is_null() {
                break;
            }
            prev = hwnd;

            let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
            if len <= 0 {
                continue;
            }
            let class_name = String::from_utf16_lossy(&buf[..len as usize]);
            if class_name == RESIDENT_WINDOW_CLASS {
                let ok = unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
                if ok == 0 {
                    return Err(format!(
                        "PostMessageW(WM_CLOSE) failed: {}",
                        io::Error::last_os_error()
                    ));
                }
                posted = true;
            }
        }

        if posted {
            wait_for_running_state(false);
            return Ok(());
        }

        if is_resident_running() {
            let msg = "resident process is running, but its message window could not be found";
            return Err(msg.to_owned());
        }

        Ok(())
    }

    pub(super) fn set_resident_autostart(enabled: bool) -> Result<(), String> {
        let subkey = encode_utf16_nul(AUTOSTART_SUBKEY);
        let value_name = encode_utf16_nul(AUTOSTART_VALUE_NAME);

        if enabled {
            let exe_path = resident_exe_path()?;
            if !exe_path.is_file() {
                return Err(format!(
                    "{RESIDENT_EXE_NAME} is not installed with this build ({})",
                    exe_path.display()
                ));
            }

            let mut hkey: HKey = ptr::null_mut();
            let status = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    subkey.as_ptr(),
                    0,
                    ptr::null(),
                    0,
                    KEY_SET_VALUE,
                    ptr::null(),
                    &mut hkey,
                    ptr::null_mut(),
                )
            };
            if status != ERROR_SUCCESS {
                return Err(format!(
                    "failed to open autostart registry key: {}",
                    io::Error::from_raw_os_error(status)
                ));
            }
            let _guard = RegKeyGuard(hkey);

            let command = format_autostart_command(&exe_path);
            let data_w = encode_utf16_nul(&command);
            let byte_len = u32::try_from(data_w.len() * mem::size_of::<u16>())
                .map_err(|_| "autostart command path is too long".to_owned())?;
            let status = unsafe {
                RegSetValueExW(
                    hkey,
                    value_name.as_ptr(),
                    0,
                    REG_SZ,
                    data_w.as_ptr().cast::<u8>(),
                    byte_len,
                )
            };
            if status != ERROR_SUCCESS {
                return Err(format!(
                    "failed to write autostart registry value: {}",
                    io::Error::from_raw_os_error(status)
                ));
            }
            Ok(())
        } else {
            let mut hkey: HKey = ptr::null_mut();
            let status = unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    subkey.as_ptr(),
                    0,
                    KEY_SET_VALUE,
                    &mut hkey,
                )
            };
            if status == ERROR_FILE_NOT_FOUND {
                return Ok(());
            }
            if status != ERROR_SUCCESS {
                return Err(format!(
                    "failed to open autostart registry key: {}",
                    io::Error::from_raw_os_error(status)
                ));
            }
            let _guard = RegKeyGuard(hkey);

            let status = unsafe { RegDeleteValueW(hkey, value_name.as_ptr()) };
            if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                Err(format!(
                    "failed to delete autostart registry value: {}",
                    io::Error::from_raw_os_error(status)
                ))
            }
        }
    }

    fn is_resident_running() -> bool {
        let name_w = encode_utf16_nul(RESIDENT_MUTEX_NAME);
        let handle = unsafe { OpenMutexW(SYNCHRONIZE, 0, name_w.as_ptr()) };
        if handle.is_null() {
            return false;
        }
        unsafe {
            CloseHandle(handle);
        }
        true
    }

    fn wait_for_running_state(expected: bool) {
        let deadline = Instant::now() + STATE_SETTLE_TIMEOUT;
        while is_resident_running() != expected && Instant::now() < deadline {
            thread::sleep(STATE_SETTLE_STEP);
        }
    }

    fn read_autostart_enabled() -> bool {
        let subkey = encode_utf16_nul(AUTOSTART_SUBKEY);
        let value_name = encode_utf16_nul(AUTOSTART_VALUE_NAME);
        let mut len: u32 = 0;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                value_name.as_ptr(),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut len,
            )
        };
        if status != ERROR_SUCCESS || len < 2 {
            return false;
        }

        let unit_count = (len as usize).div_ceil(2);
        let mut buf = vec![0u16; unit_count];
        let mut byte_len = (buf.len() * mem::size_of::<u16>()) as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                value_name.as_ptr(),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                buf.as_mut_ptr().cast::<c_void>(),
                &mut byte_len,
            )
        };
        if status != ERROR_SUCCESS {
            return false;
        }

        let value = decode_utf16_nul(&buf);
        !value.trim().is_empty()
    }

    fn encode_utf16_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn decode_utf16_nul(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use switchboard_core::ddc::{VCP_POWER_MODE, VCP_VOLUME};

    use super::*;

    fn sample_monitor(id: &str, name: &str, ddc: bool) -> MonitorInfo {
        MonitorInfo {
            id: id.to_owned(),
            name: name.to_owned(),
            manufacturer: "GSM".to_owned(),
            product_code: 0x778B,
            display_device: r"\\.\DISPLAY1".to_owned(),
            primary: false,
            ddc,
        }
    }

    #[test]
    fn scale_percent_to_max_rounds_and_clamps() {
        assert_eq!(scale_percent_to_max(0, 100), 0);
        assert_eq!(scale_percent_to_max(50, 100), 50);
        assert_eq!(scale_percent_to_max(100, 100), 100);
        assert_eq!(scale_percent_to_max(150, 100), 100);

        assert_eq!(scale_percent_to_max(0, 255), 0);
        assert_eq!(scale_percent_to_max(50, 255), 128);
        assert_eq!(scale_percent_to_max(100, 255), 255);

        assert_eq!(scale_percent_to_max(25, 200), 50);
        assert_eq!(scale_percent_to_max(50, 1), 1);
        assert_eq!(scale_percent_to_max(49, 1), 0);
        assert_eq!(scale_percent_to_max(75, 0), 0);
        assert_eq!(scale_percent_to_max(100, u16::MAX), u16::MAX);
        assert_eq!(scale_percent_to_max(50, u16::MAX), 32_768);
    }

    #[test]
    fn parses_vcp_60_input_sources_from_capabilities_strings() {
        let lg_caps = "(prot(monitor)type(lcd)model(LG ULTRAGEAR)\
            cmds(01 02 03 07 0C E3 F3)\
            vcp(02 04 10 12 14(05 08 0B) 60(0F 11 12 1B) D6(01 04 05))\
            mswhql(1)mccs_ver(2.1))";
        assert_eq!(
            parse_input_source_codes(lg_caps),
            vec![0x0F, 0x11, 0x12, 0x1B]
        );

        let spaced_and_lower = "(prot(monitor)vcp(10 12 60 (0f 11 0F 12)))";
        assert_eq!(
            parse_input_source_codes(spaced_and_lower),
            vec![0x0F, 0x11, 0x12]
        );

        let nested_60_in_other_code = "(prot(monitor)vcp(14(60 05) 60(11 12)))";
        assert_eq!(
            parse_input_source_codes(nested_60_in_other_code),
            vec![0x11, 0x12]
        );

        let outside_vcp = "(prot(monitor)vcp(10 12)model(60(01 02)))";
        assert!(parse_input_source_codes(outside_vcp).is_empty());

        let bare_60_without_list = "(prot(monitor)vcp(10 12 60 62))";
        assert!(parse_input_source_codes(bare_60_without_list).is_empty());

        let truncated = "(prot(monitor)vcp(10 12 60(0F 11";
        assert_eq!(parse_input_source_codes(truncated), vec![0x0F, 0x11]);

        let fragment = "60(01 0F 99)";
        assert_eq!(parse_input_source_codes(fragment), vec![0x01, 0x0F, 0x99]);
    }

    #[test]
    fn builds_input_options_from_caps_or_falls_back_to_current_input() {
        let caps = "(prot(monitor)vcp(10 12 60(0F 11 12)))";
        let current = Some(VcpValue {
            current: 0x11,
            max: 0x12,
        });
        let options = build_input_options(Some(caps), current);
        assert_eq!(
            options,
            vec![
                InputOptionView {
                    value: 0x0F,
                    label: "DP-1".to_owned(),
                },
                InputOptionView {
                    value: 0x11,
                    label: "HDMI-1".to_owned(),
                },
                InputOptionView {
                    value: 0x12,
                    label: "HDMI-2".to_owned(),
                },
            ]
        );

        // Monitor omits capabilities (e.g. Dell S2715H): fall back to current input only.
        let fallback = build_input_options(None, current);
        assert_eq!(
            fallback,
            vec![InputOptionView {
                value: 0x11,
                label: "HDMI-1".to_owned(),
            }]
        );

        // Current input missing from capabilities is appended with a formatted fallback label.
        let extra = build_input_options(
            Some(caps),
            Some(VcpValue {
                current: 0x99,
                max: 0x99,
            }),
        );
        assert_eq!(extra.len(), 4);
        assert_eq!(
            extra[3],
            InputOptionView {
                value: 0x99,
                label: "Input 0x99".to_owned(),
            }
        );

        assert!(build_input_options(None, None).is_empty());
    }

    #[test]
    fn validates_ui_and_set_all_vcp_codes_before_io() {
        assert!(validate_ui_vcp_code(VCP_BRIGHTNESS).is_ok());
        assert!(validate_ui_vcp_code(VCP_CONTRAST).is_ok());
        assert!(validate_ui_vcp_code(VCP_INPUT_SOURCE).is_ok());
        assert!(validate_ui_vcp_code(VCP_VOLUME).is_err());
        assert!(validate_ui_vcp_code(VCP_POWER_MODE).is_err());
        assert!(validate_ui_vcp_code(0xFF).is_err());

        assert!(validate_set_all_args(VCP_BRIGHTNESS, 0).is_ok());
        assert!(validate_set_all_args(VCP_CONTRAST, 100).is_ok());
        assert!(validate_set_all_args(VCP_INPUT_SOURCE, 50).is_err());
        assert!(validate_set_all_args(VCP_POWER_MODE, 50).is_err());
        assert!(validate_set_all_args(VCP_BRIGHTNESS, 101).is_err());
    }

    #[test]
    fn set_all_monitors_with_scales_per_monitor_max_and_collects_skips() {
        let monitors = vec![
            sample_monitor("GSM778B-1", "LG ULTRAGEAR", true),
            sample_monitor("DEL40BB-2", "DELL S2715H", true),
            sample_monitor("AOC002A-3", "AOC 24G2", false),
        ];

        let mut writes: Vec<(String, u8, u16)> = Vec::new();
        // Cells: the read and write closures both see the simulated monitor values.
        let lg_val = std::cell::Cell::new(40u16);
        let dell_val = std::cell::Cell::new(80u16);

        let report = set_all_monitors_with(
            VCP_BRIGHTNESS,
            50,
            || Ok(monitors),
            |id, code| {
                assert_eq!(code, VCP_BRIGHTNESS);
                match id {
                    "GSM778B-1" => Ok(VcpValue {
                        current: lg_val.get(),
                        max: 100,
                    }),
                    "DEL40BB-2" => Ok(VcpValue {
                        current: dell_val.get(),
                        max: 255,
                    }),
                    "AOC002A-3" => Err(DdcError::Win32 {
                        op: "GetVCPFeatureAndVCPFeatureReply",
                        source: io::Error::other("DDC/CI unsupported"),
                    }
                    .into()),
                    other => panic!("unexpected monitor id: {other}"),
                }
            },
            |id, code, target| {
                writes.push((id.to_owned(), code, target));
                match id {
                    "GSM778B-1" => {
                        lg_val.set(target);
                        Ok(())
                    }
                    "DEL40BB-2" => {
                        dell_val.set(target);
                        Err(DdcError::Win32 {
                            op: "SetVCPFeature",
                            source: io::Error::other("monitor busy"),
                        }
                        .into())
                    }
                    other => panic!("unexpected write to {other}"),
                }
            },
        )
        .expect("set_all_monitors_with should succeed");

        assert_eq!(
            writes,
            vec![
                ("GSM778B-1".to_owned(), VCP_BRIGHTNESS, 50),
                ("DEL40BB-2".to_owned(), VCP_BRIGHTNESS, 128),
            ]
        );
        assert_eq!(
            report.results,
            vec![MonitorSetResult {
                id: "GSM778B-1".to_owned(),
                name: "LG ULTRAGEAR".to_owned(),
                current: 50,
                max: 100,
            }]
        );
        assert_eq!(report.skipped.len(), 2);
        assert_eq!(report.skipped[0].id, "DEL40BB-2");
        assert!(report.skipped[0].error.contains("monitor busy"));
        assert_eq!(report.skipped[1].id, "AOC002A-3");
        assert!(report.skipped[1].error.contains("DDC/CI unsupported"));
    }

    #[test]
    fn monitor_view_and_resident_helpers_match_expected_shapes() {
        let info = sample_monitor("GSM778B-1", "LG ULTRAGEAR", true);
        let view = MonitorView::from(info);
        let json = serde_json::to_value(&view).unwrap();
        assert_eq!(json["id"], "GSM778B-1");
        assert_eq!(json["name"], "LG ULTRAGEAR");
        assert_eq!(json["manufacturer"], "GSM");
        assert_eq!(json["productCode"], 0x778B);
        assert_eq!(json["primary"], false);
        assert_eq!(json["ddc"], true);
        assert!(json.get("displayDevice").is_none());
        assert!(json.get("serial").is_none());

        let dir = Path::new("Switchboard");
        let exe = dir.join("switchboard.exe");
        let resident = resident_exe_path_from(&exe).unwrap();
        let expected_resident = dir.join(RESIDENT_EXE_NAME);
        assert_eq!(resident, expected_resident);
        assert_eq!(
            format_autostart_command(&resident),
            format!("\"{}\"", expected_resident.display())
        );
    }
}
