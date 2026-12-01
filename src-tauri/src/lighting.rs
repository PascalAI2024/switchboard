//! OpenRGB lighting Tauri commands and fixed-URL Windows download launcher.
//!
//! All TCP I/O runs inside `tauri::async_runtime::spawn_blocking` using one short-lived
//! connection per command. When OpenRGB is not running, [`lighting_status`] returns
//! `running: false` cleanly rather than an error so the UI renders the quiet absence state.

use serde::Serialize;
use switchboard_core::openrgb::{self, Client, Controller, OpenRgbError, Rgb};

/// Fixed URL opened by [`open_openrgb_download`]. Never parameterized from the frontend.
pub const OPENRGB_DOWNLOAD_URL: &str = "https://openrgb.org";

/// UI-facing summary of one OpenRGB zone.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LightingZoneView {
    pub name: String,
    pub zone_type: String,
    pub led_count: u32,
}

/// UI-facing summary of one OpenRGB controller (serial numbers are never included).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LightingControllerView {
    pub index: u32,
    pub name: String,
    pub vendor: String,
    pub device_type: String,
    pub led_count: usize,
    pub zones: Vec<LightingZoneView>,
    pub colors: Vec<Rgb>,
}

impl From<Controller> for LightingControllerView {
    fn from(ctrl: Controller) -> Self {
        let zones = ctrl
            .zones
            .into_iter()
            .map(|zone| LightingZoneView {
                name: zone.name,
                zone_type: zone.zone_type.label().to_owned(),
                led_count: zone.leds_count,
            })
            .collect();
        Self {
            index: ctrl.index,
            name: ctrl.name,
            vendor: ctrl.vendor,
            device_type: ctrl.device_type.label().to_owned(),
            led_count: ctrl.leds.len(),
            zones,
            colors: ctrl.colors,
        }
    }
}

/// Connection state and controllers reported by the local OpenRGB SDK server.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LightingStatus {
    pub running: bool,
    pub host: String,
    pub port: u16,
    pub protocol_version: Option<u32>,
    pub controllers: Vec<LightingControllerView>,
}

fn lighting_status_at(host: &str, port: u16) -> Result<LightingStatus, String> {
    let mut client = match Client::connect(host, port, openrgb::DEFAULT_TIMEOUT) {
        Ok(client) => client,
        Err(OpenRgbError::NotRunning { .. }) => {
            return Ok(LightingStatus {
                running: false,
                host: host.to_owned(),
                port,
                protocol_version: None,
                controllers: Vec::new(),
            });
        }
        Err(err) => return Err(err.to_string()),
    };

    let protocol_version = client.protocol_version();
    let controllers = client
        .controllers()
        .map_err(|err| err.to_string())?
        .into_iter()
        .map(LightingControllerView::from)
        .collect();

    Ok(LightingStatus {
        running: true,
        host: host.to_owned(),
        port,
        protocol_version: Some(protocol_version),
        controllers,
    })
}

fn set_lighting_color_at(
    host: &str,
    port: u16,
    index: u32,
    rgb_hex: &str,
) -> Result<LightingControllerView, String> {
    let color = Rgb::from_hex(rgb_hex).map_err(|err| err.to_string())?;
    let mut client =
        Client::connect(host, port, openrgb::DEFAULT_TIMEOUT).map_err(|err| err.to_string())?;

    let count = client.controller_count().map_err(|err| err.to_string())?;
    if index >= count {
        return Err(OpenRgbError::InvalidControllerIndex { index, count }.to_string());
    }

    let ctrl = client.controller(index).map_err(|err| err.to_string())?;
    let led_count = ctrl.leds.len();
    if led_count == 0 {
        return Err(format!(
            "controller {index} ({}) has no addressable LEDs",
            ctrl.name
        ));
    }

    let colors = vec![color; led_count];
    client
        .set_controller_colors(index, &colors)
        .map_err(|err| err.to_string())?;

    let updated = client.controller(index).map_err(|err| err.to_string())?;
    Ok(LightingControllerView::from(updated))
}

fn lighting_profiles_at(host: &str, port: u16) -> Result<Vec<String>, String> {
    let mut client = match Client::connect(host, port, openrgb::DEFAULT_TIMEOUT) {
        Ok(client) => client,
        Err(OpenRgbError::NotRunning { .. }) => return Ok(Vec::new()),
        Err(err) => return Err(err.to_string()),
    };

    match client.profile_list() {
        Ok(profiles) => Ok(profiles),
        Err(OpenRgbError::UnsupportedOperation { .. }) => Ok(Vec::new()),
        Err(err) => Err(err.to_string()),
    }
}

fn load_lighting_profile_at(host: &str, port: u16, name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("profile name must not be empty".to_owned());
    }
    let mut client =
        Client::connect(host, port, openrgb::DEFAULT_TIMEOUT).map_err(|err| err.to_string())?;
    client.load_profile(name).map_err(|err| err.to_string())
}

#[tauri::command]
pub async fn lighting_status() -> Result<LightingStatus, String> {
    tauri::async_runtime::spawn_blocking(|| {
        lighting_status_at(openrgb::DEFAULT_HOST, openrgb::DEFAULT_PORT)
    })
    .await
    .map_err(|err| format!("lighting status task failed: {err}"))?
}

#[tauri::command]
pub async fn set_lighting_color(
    index: u32,
    rgb_hex: String,
) -> Result<LightingControllerView, String> {
    tauri::async_runtime::spawn_blocking(move || {
        set_lighting_color_at(
            openrgb::DEFAULT_HOST,
            openrgb::DEFAULT_PORT,
            index,
            &rgb_hex,
        )
    })
    .await
    .map_err(|err| format!("lighting color write task failed: {err}"))?
}

#[tauri::command]
pub async fn lighting_profiles() -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        lighting_profiles_at(openrgb::DEFAULT_HOST, openrgb::DEFAULT_PORT)
    })
    .await
    .map_err(|err| format!("lighting profiles task failed: {err}"))?
}

#[tauri::command]
pub async fn load_lighting_profile(name: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        load_lighting_profile_at(openrgb::DEFAULT_HOST, openrgb::DEFAULT_PORT, &name)
    })
    .await
    .map_err(|err| format!("lighting profile load task failed: {err}"))?
}

#[tauri::command]
pub async fn open_openrgb_download() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(open_openrgb_download_blocking)
        .await
        .map_err(|err| format!("open OpenRGB download task failed: {err}"))?
}

#[cfg(windows)]
fn open_openrgb_download_blocking() -> Result<(), String> {
    win32_shell::open_url(OPENRGB_DOWNLOAD_URL)
}

#[cfg(not(windows))]
fn open_openrgb_download_blocking() -> Result<(), String> {
    Err("opening the OpenRGB download page is only supported on Windows".to_owned())
}

#[cfg(windows)]
mod win32_shell {
    use std::ffi::c_void;
    use std::ptr;

    type Hwnd = *mut c_void;
    type HInstance = *mut c_void;

    const SW_SHOWNORMAL: i32 = 1;

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: Hwnd,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> HInstance;
    }

    pub(super) fn open_url(url: &str) -> Result<(), String> {
        let operation = encode_utf16_nul("open");
        let file = encode_utf16_nul(url);
        let result = unsafe {
            ShellExecuteW(
                ptr::null_mut(),
                operation.as_ptr(),
                file.as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        let code = result.addr();
        if code > 32 {
            Ok(())
        } else {
            Err(format!("ShellExecuteW failed with status code {code}"))
        }
    }

    fn encode_utf16_nul(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use switchboard_core::openrgb::{DeviceType, Led, Zone, ZoneType};

    use super::*;

    #[test]
    fn lighting_controller_view_matches_expected_camel_case_contract_without_serial() {
        let ctrl = Controller {
            index: 1,
            device_type: DeviceType::Keyboard,
            name: "Demo Keyboard".to_owned(),
            vendor: "Acme".to_owned(),
            description: "RGB Board".to_owned(),
            version: "1.0".to_owned(),
            location: "HID: kbd0".to_owned(),
            active_mode: 0,
            modes: Vec::new(),
            zones: vec![Zone {
                name: "Keys".to_owned(),
                zone_type: ZoneType::Matrix,
                leds_min: 2,
                leds_max: 2,
                leds_count: 2,
                matrix: None,
                segments: Vec::new(),
            }],
            leds: vec![
                Led {
                    name: "Key 1".to_owned(),
                    value: 0,
                },
                Led {
                    name: "Key 2".to_owned(),
                    value: 1,
                },
            ],
            colors: vec![Rgb::new(0x2F, 0x6F, 0xDF), Rgb::new(0x2F, 0x6F, 0xDF)],
        };

        let view = LightingControllerView::from(ctrl);
        let json = serde_json::to_value(&view).unwrap();
        assert_eq!(json["index"], 1);
        assert_eq!(json["name"], "Demo Keyboard");
        assert_eq!(json["vendor"], "Acme");
        assert_eq!(json["deviceType"], "Keyboard");
        assert_eq!(json["ledCount"], 2);
        assert_eq!(json["zones"][0]["name"], "Keys");
        assert_eq!(json["zones"][0]["zoneType"], "Matrix");
        assert_eq!(json["zones"][0]["ledCount"], 2);
        assert_eq!(json["colors"][0]["r"], 0x2F);
        assert!(json.get("serial").is_none());
    }

    #[test]
    fn lighting_status_reports_not_running_when_port_is_closed() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);

        let status = lighting_status_at("127.0.0.1", port).expect("absence is not an error");
        assert!(!status.running);
        assert_eq!(status.host, "127.0.0.1");
        assert_eq!(status.port, port);
        assert_eq!(status.protocol_version, None);
        assert!(status.controllers.is_empty());

        let profiles = lighting_profiles_at("127.0.0.1", port).expect("absence returns empty");
        assert!(profiles.is_empty());
    }

    #[test]
    fn rejects_invalid_hex_and_empty_profile_before_connecting() {
        assert!(set_lighting_color_at("127.0.0.1", 1, 0, "not-a-color").is_err());
        assert!(load_lighting_profile_at("127.0.0.1", 1, "").is_err());
        assert_eq!(OPENRGB_DOWNLOAD_URL, "https://openrgb.org");
    }
}
