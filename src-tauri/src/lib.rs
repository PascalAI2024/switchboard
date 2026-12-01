use switchboard_core::hid::HidDeviceInfo;

#[tauri::command]
async fn list_hid_devices() -> Result<Vec<HidDeviceInfo>, String> {
    switchboard_core::hid::enumerate().map_err(|err| err.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![list_hid_devices])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
