mod devices;
mod lighting;
mod monitors;

use std::path::PathBuf;

use switchboard_core::hid::HidDeviceInfo;
use tauri::Manager;

use crate::devices::{AppState, DeviceView, ModuleDiagnostic, WriteResult};

#[cfg(debug_assertions)]
fn resolve_modules_dir(_app: &tauri::App) -> Result<PathBuf, String> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../modules");
    Ok(PathBuf::from(dir))
}

#[cfg(not(debug_assertions))]
fn resolve_modules_dir(app: &tauri::App) -> Result<PathBuf, String> {
    app.path()
        .resource_dir()
        .map(|dir| dir.join("modules"))
        .map_err(|err| format!("failed to locate bundled resource directory: {err}"))
}

fn enumerate_hid() -> Result<Vec<HidDeviceInfo>, String> {
    switchboard_core::hid::enumerate().map_err(|err| err.to_string())
}

#[tauri::command]
async fn list_hid_devices() -> Result<Vec<HidDeviceInfo>, String> {
    tauri::async_runtime::spawn_blocking(enumerate_hid)
        .await
        .map_err(|err| format!("HID enumeration task failed: {err}"))?
}

#[tauri::command]
async fn list_devices(state: tauri::State<'_, AppState>) -> Result<Vec<DeviceView>, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.list_devices())
        .await
        .map_err(|err| format!("device listing task failed: {err}"))?
}

#[tauri::command]
fn list_diagnostics(state: tauri::State<'_, AppState>) -> Vec<ModuleDiagnostic> {
    state.inner().diagnostics()
}

#[tauri::command]
async fn read_capability(
    state: tauri::State<'_, AppState>,
    key: String,
    cap: String,
) -> Result<Option<i64>, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.read_capability(&key, &cap))
        .await
        .map_err(|err| format!("capability read task failed: {err}"))?
}

#[tauri::command]
async fn write_capability(
    state: tauri::State<'_, AppState>,
    key: String,
    cap: String,
    value: i64,
) -> Result<WriteResult, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.write_capability(&key, &cap, value))
        .await
        .map_err(|err| format!("capability write task failed: {err}"))?
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let modules_dir = resolve_modules_dir(app);
            app.manage(AppState::from_modules_dir(modules_dir));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_hid_devices,
            list_devices,
            list_diagnostics,
            read_capability,
            write_capability,
            monitors::list_monitors,
            monitors::read_monitor,
            monitors::set_monitor_vcp,
            monitors::set_all_monitors,
            monitors::resident_status,
            monitors::start_resident,
            monitors::stop_resident,
            monitors::set_resident_autostart,
            lighting::lighting_status,
            lighting::set_lighting_color,
            lighting::lighting_profiles,
            lighting::load_lighting_profile,
            lighting::open_openrgb_download
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
