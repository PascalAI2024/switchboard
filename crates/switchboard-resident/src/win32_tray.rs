//! Direct Win32 FFI tray icon, message-only window (`HWND_MESSAGE`), single-instance
//! mutex, and global hotkey (`RegisterHotKey`) loop for `switchboard-resident`.
//!
//! Uses only `W` (UTF-16) Win32 APIs and blocks on a plain `GetMessageW` loop with
//! zero timers, zero polling, zero background threads, and zero idle allocations.

use std::ffi::{OsString, c_void};
use std::io;
use std::mem;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::ptr;

use switchboard_core::ddc;

use crate::config::{
    HotkeyAction, ResolvedHotkey, config_path_from_appdata_dir, encode_utf16_fixed,
    format_action_summary, format_tooltip, load_config_from_path,
};

type Handle = *mut c_void;
type Hwnd = *mut c_void;
type HInstance = *mut c_void;
type HModule = *mut c_void;
type HIcon = *mut c_void;
type HCursor = *mut c_void;
type HBrush = *mut c_void;
type HMenu = *mut c_void;
type WParam = usize;
type LParam = isize;
type LResult = isize;
type WndProc = Option<unsafe extern "system" fn(Hwnd, u32, WParam, LParam) -> LResult>;

/// `((HWND)-3)` from Windows SDK `WinUser.h`.
const HWND_MESSAGE: Hwnd = ptr::without_provenance_mut((-3isize) as usize);

/// `MAKEINTRESOURCEW(32512)` from Windows SDK `WinUser.h`.
const IDI_APPLICATION: *const u16 = ptr::without_provenance(32_512);

const WM_NULL: u32 = 0x0000;
const WM_DESTROY: u32 = 0x0002;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_HOTKEY: u32 = 0x0312;
const WM_APP: u32 = 0x8000;
const WM_TRAYICON: u32 = WM_APP + 1;

const GWLP_USERDATA: i32 = -21;

const NIM_ADD: u32 = 0x0000_0000;
const NIM_MODIFY: u32 = 0x0000_0001;
const NIM_DELETE: u32 = 0x0000_0002;

const NIF_MESSAGE: u32 = 0x0000_0001;
const NIF_ICON: u32 = 0x0000_0002;
const NIF_TIP: u32 = 0x0000_0004;

const MF_STRING: u32 = 0x0000_0000;
const MF_SEPARATOR: u32 = 0x0000_0800;

const TPM_LEFTALIGN: u32 = 0x0000;
const TPM_RIGHTBUTTON: u32 = 0x0002;
const TPM_BOTTOMALIGN: u32 = 0x0020;
const TPM_NONOTIFY: u32 = 0x0080;
const TPM_RETURNCMD: u32 = 0x0100;

const ERROR_ALREADY_EXISTS: u32 = 183;
const S_OK: i32 = 0;

const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
const ATTACH_PARENT_PROCESS: u32 = u32::MAX;

const TRAY_ICON_ID: u32 = 1;
const MENU_BRIGHTNESS_UP: usize = 1001;
const MENU_BRIGHTNESS_DOWN: usize = 1002;
const MENU_QUIT: usize = 1003;

const MUTEX_NAME: &str = "Local\\SwitchboardResidentMutex";
const WINDOW_CLASS_NAME: &str = "SwitchboardResidentWindow";
const WINDOW_TITLE: &str = "Switchboard Resident";

/// `FOLDERID_RoamingAppData`: `{3EB685DB-65F9-4CF6-A03A-E3EF65729F3D}` (`KnownFolders.h`).
const FOLDERID_ROAMING_APPDATA: Guid = Guid {
    data1: 0x3EB6_85DB,
    data2: 0x65F9,
    data3: 0x4CF6,
    data4: [0xA0, 0x3A, 0xE3, 0xEF, 0x65, 0x72, 0x9F, 0x3D],
};

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
#[allow(dead_code)]
struct Msg {
    hwnd: Hwnd,
    message: u32,
    w_param: WParam,
    l_param: LParam,
    time: u32,
    pt: Point,
}

impl Msg {
    fn zeroed() -> Self {
        Self {
            hwnd: ptr::null_mut(),
            message: 0,
            w_param: 0,
            l_param: 0,
            time: 0,
            pt: Point::default(),
        }
    }
}

#[repr(C)]
#[allow(dead_code)]
struct WndClassExW {
    cb_size: u32,
    style: u32,
    lpfn_wnd_proc: WndProc,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: HInstance,
    h_icon: HIcon,
    h_cursor: HCursor,
    hbr_background: HBrush,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
    h_icon_sm: HIcon,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(dead_code)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
#[allow(dead_code)]
struct NotifyIconDataW {
    cb_size: u32,
    h_wnd: Hwnd,
    u_id: u32,
    u_flags: u32,
    u_callback_message: u32,
    h_icon: HIcon,
    sz_tip: [u16; 128],
    dw_state: u32,
    dw_state_mask: u32,
    sz_info: [u16; 256],
    u_timeout_or_version: u32,
    sz_info_title: [u16; 64],
    dw_info_flags: u32,
    guid_item: Guid,
    h_balloon_icon: HIcon,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(lp_module_name: *const u16) -> HModule;

    fn CreateMutexW(
        lp_mutex_attributes: *const c_void,
        b_initial_owner: i32,
        lp_name: *const u16,
    ) -> Handle;

    fn CloseHandle(h_object: Handle) -> i32;

    fn GetLastError() -> u32;

    fn GetStdHandle(n_std_handle: u32) -> Handle;

    fn AttachConsole(dw_process_id: u32) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassExW(lpwcx: *const WndClassExW) -> u16;

    fn UnregisterClassW(lp_class_name: *const u16, h_instance: HInstance) -> i32;

    fn CreateWindowExW(
        dw_ex_style: u32,
        lp_class_name: *const u16,
        lp_window_name: *const u16,
        dw_style: u32,
        x: i32,
        y: i32,
        n_width: i32,
        n_height: i32,
        h_wnd_parent: Hwnd,
        h_menu: HMenu,
        h_instance: HInstance,
        lp_param: *mut c_void,
    ) -> Hwnd;

    fn DestroyWindow(h_wnd: Hwnd) -> i32;

    fn DefWindowProcW(h_wnd: Hwnd, msg: u32, w_param: WParam, l_param: LParam) -> LResult;

    fn GetMessageW(
        lp_msg: *mut Msg,
        h_wnd: Hwnd,
        w_msg_filter_min: u32,
        w_msg_filter_max: u32,
    ) -> i32;

    fn TranslateMessage(lp_msg: *const Msg) -> i32;

    fn DispatchMessageW(lp_msg: *const Msg) -> LResult;

    fn PostQuitMessage(n_exit_code: i32);

    fn PostMessageW(h_wnd: Hwnd, msg: u32, w_param: WParam, l_param: LParam) -> i32;

    fn RegisterWindowMessageW(lp_string: *const u16) -> u32;

    fn RegisterHotKey(h_wnd: Hwnd, id: i32, fs_modifiers: u32, vk: u32) -> i32;

    fn UnregisterHotKey(h_wnd: Hwnd, id: i32) -> i32;

    fn LoadIconW(h_instance: HInstance, lp_icon_name: *const u16) -> HIcon;

    fn CreatePopupMenu() -> HMenu;

    fn AppendMenuW(
        h_menu: HMenu,
        u_flags: u32,
        u_id_new_item: usize,
        lp_new_item: *const u16,
    ) -> i32;

    fn DestroyMenu(h_menu: HMenu) -> i32;

    fn GetCursorPos(lp_point: *mut Point) -> i32;

    fn SetForegroundWindow(h_wnd: Hwnd) -> i32;

    fn TrackPopupMenu(
        h_menu: HMenu,
        u_flags: u32,
        x: i32,
        y: i32,
        n_reserved: i32,
        h_wnd: Hwnd,
        prc_rect: *const c_void,
    ) -> i32;

    #[cfg(target_pointer_width = "64")]
    fn SetWindowLongPtrW(h_wnd: Hwnd, n_index: i32, dw_new_long: isize) -> isize;

    #[cfg(target_pointer_width = "64")]
    fn GetWindowLongPtrW(h_wnd: Hwnd, n_index: i32) -> isize;

    #[cfg(target_pointer_width = "32")]
    fn SetWindowLongW(h_wnd: Hwnd, n_index: i32, dw_new_long: i32) -> i32;

    #[cfg(target_pointer_width = "32")]
    fn GetWindowLongW(h_wnd: Hwnd, n_index: i32) -> i32;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn Shell_NotifyIconW(dw_message: u32, lp_data: *mut NotifyIconDataW) -> i32;

    fn SHGetKnownFolderPath(
        rfid: *const Guid,
        dw_flags: u32,
        h_token: Handle,
        ppsz_path: *mut *mut u16,
    ) -> i32;
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoTaskMemFree(pv: *mut c_void);
}

struct MutexGuard(Handle);

impl Drop for MutexGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

struct CoTaskMemGuard(*mut u16);

impl Drop for CoTaskMemGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(self.0.cast::<c_void>());
            }
        }
    }
}

struct WindowClassGuard {
    class_name: Vec<u16>,
    h_instance: HInstance,
}

impl Drop for WindowClassGuard {
    fn drop(&mut self) {
        unsafe {
            UnregisterClassW(self.class_name.as_ptr(), self.h_instance);
        }
    }
}

struct MenuGuard(HMenu);

impl Drop for MenuGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                DestroyMenu(self.0);
            }
        }
    }
}

struct ResidentState {
    icon: HIcon,
    taskbar_created_msg: u32,
    registered_hotkeys: Vec<ResolvedHotkey>,
    notices: Vec<String>,
    last_result: Option<String>,
}

impl ResidentState {
    fn tooltip(&self) -> String {
        format_tooltip(self.last_result.as_deref(), &self.notices)
    }
}

/// Attach to the parent console in `--once` CLI mode when a release build
/// (`windows_subsystem = "windows"`) is invoked interactively without redirected stdout.
pub fn attach_parent_console_if_needed() {
    let stdout = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    if stdout.is_null() {
        let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
}

/// Run the single-instance tray resident until the user quits via the tray menu.
///
/// Returns `Ok(())` immediately (exit 0) if another instance already holds the named mutex.
pub fn run_resident() -> Result<(), String> {
    let Some(_mutex_guard) = acquire_single_instance_mutex()? else {
        return Ok(());
    };

    let config_path = resolve_config_path();
    let loaded = load_config_from_path(config_path.as_deref());

    let h_instance = unsafe { GetModuleHandleW(ptr::null()) };
    let class_name = encode_utf16_nul(WINDOW_CLASS_NAME);
    let window_title = encode_utf16_nul(WINDOW_TITLE);

    let wc = WndClassExW {
        cb_size: mem::size_of::<WndClassExW>() as u32,
        style: 0,
        lpfn_wnd_proc: Some(wnd_proc),
        cb_cls_extra: 0,
        cb_wnd_extra: 0,
        h_instance,
        h_icon: ptr::null_mut(),
        h_cursor: ptr::null_mut(),
        hbr_background: ptr::null_mut(),
        lpsz_menu_name: ptr::null(),
        lpsz_class_name: class_name.as_ptr(),
        h_icon_sm: ptr::null_mut(),
    };

    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        return Err(format!(
            "RegisterClassExW failed: {}",
            io::Error::last_os_error()
        ));
    }
    let _class_guard = WindowClassGuard {
        class_name: class_name.clone(),
        h_instance,
    };

    // Message-only window (`HWND_MESSAGE`) owns hotkeys and the tray callback with
    // zero visible UI. Note: Windows limits `HWND_BROADCAST` delivery on `HWND_MESSAGE`
    // windows, so `TaskbarCreated` is registered and handled below if delivered.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            window_title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            ptr::null_mut(),
            h_instance,
            ptr::null_mut(),
        )
    };
    if hwnd.is_null() {
        return Err(format!(
            "CreateWindowExW failed: {}",
            io::Error::last_os_error()
        ));
    }

    let taskbar_created_w = encode_utf16_nul("TaskbarCreated");
    let taskbar_created_msg = unsafe { RegisterWindowMessageW(taskbar_created_w.as_ptr()) };
    let icon = unsafe { LoadIconW(ptr::null_mut(), IDI_APPLICATION) };

    let mut registered_hotkeys = Vec::with_capacity(loaded.hotkeys.len());
    let mut taken_hotkeys = Vec::new();
    for hk in loaded.hotkeys {
        let ok = unsafe {
            RegisterHotKey(
                hwnd,
                hk.id,
                hk.parsed.registration_modifiers(),
                hk.parsed.vk,
            )
        };
        if ok != 0 {
            registered_hotkeys.push(hk);
        } else {
            taken_hotkeys.push(hk.keys);
        }
    }

    let mut notices = loaded.warnings;
    if !taken_hotkeys.is_empty() {
        notices.push(format!("Hotkey taken: {}", taken_hotkeys.join(", ")));
    }

    let mut state = Box::new(ResidentState {
        icon,
        taskbar_created_msg,
        registered_hotkeys,
        notices,
        last_result: None,
    });

    set_window_user_data(hwnd, ptr::from_mut(state.as_mut()) as isize);

    let initial_tip = state.tooltip();
    let add_ok = add_tray_icon(hwnd, state.icon, &initial_tip);
    if !add_ok {
        let err = io::Error::last_os_error();
        cleanup_window_resources(hwnd, &state.registered_hotkeys);
        return Err(format!("Shell_NotifyIconW(NIM_ADD) failed: {err}"));
    }

    // Idle loop: blocks in kernel inside `GetMessageW` with zero allocations and zero CPU.
    let mut msg = Msg::zeroed();
    loop {
        let ret = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
        if ret <= 0 {
            break;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    delete_tray_icon(hwnd);
    cleanup_window_resources(hwnd, &state.registered_hotkeys);
    Ok(())
}

fn cleanup_window_resources(hwnd: Hwnd, registered_hotkeys: &[ResolvedHotkey]) {
    for hk in registered_hotkeys {
        unsafe {
            UnregisterHotKey(hwnd, hk.id);
        }
    }
    set_window_user_data(hwnd, 0);
    unsafe {
        DestroyWindow(hwnd);
    }
}

fn acquire_single_instance_mutex() -> Result<Option<MutexGuard>, String> {
    let name_w = encode_utf16_nul(MUTEX_NAME);
    let handle = unsafe { CreateMutexW(ptr::null(), 0, name_w.as_ptr()) };
    if handle.is_null() {
        return Err(format!(
            "CreateMutexW failed: {}",
            io::Error::last_os_error()
        ));
    }

    let last_err = unsafe { GetLastError() };
    if last_err == ERROR_ALREADY_EXISTS {
        unsafe {
            CloseHandle(handle);
        }
        return Ok(None);
    }

    Ok(Some(MutexGuard(handle)))
}

fn resolve_config_path() -> Option<PathBuf> {
    let mut raw_path: *mut u16 = ptr::null_mut();
    let hr = unsafe {
        SHGetKnownFolderPath(
            &FOLDERID_ROAMING_APPDATA,
            0,
            ptr::null_mut(),
            &mut raw_path,
        )
    };
    let _guard = CoTaskMemGuard(raw_path);
    if hr == S_OK && !raw_path.is_null() {
        let mut len = 0usize;
        while unsafe { *raw_path.add(len) } != 0 {
            len += 1;
        }
        let slice = unsafe { std::slice::from_raw_parts(raw_path, len) };
        let dir = PathBuf::from(OsString::from_wide(slice));
        if !dir.as_os_str().is_empty() {
            return Some(config_path_from_appdata_dir(&dir));
        }
    }

    std::env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .map(|v| config_path_from_appdata_dir(Path::new(&v)))
}

fn build_notify_icon_data(hwnd: Hwnd, icon: HIcon, tooltip: &str, flags: u32) -> NotifyIconDataW {
    let mut nid = NotifyIconDataW {
        cb_size: mem::size_of::<NotifyIconDataW>() as u32,
        h_wnd: hwnd,
        u_id: TRAY_ICON_ID,
        u_flags: flags,
        u_callback_message: WM_TRAYICON,
        h_icon: icon,
        sz_tip: [0; 128],
        dw_state: 0,
        dw_state_mask: 0,
        sz_info: [0; 256],
        u_timeout_or_version: 0,
        sz_info_title: [0; 64],
        dw_info_flags: 0,
        guid_item: Guid::default(),
        h_balloon_icon: ptr::null_mut(),
    };
    encode_utf16_fixed(&mut nid.sz_tip, tooltip);
    nid
}

fn add_tray_icon(hwnd: Hwnd, icon: HIcon, tooltip: &str) -> bool {
    let mut nid = build_notify_icon_data(hwnd, icon, tooltip, NIF_MESSAGE | NIF_ICON | NIF_TIP);
    unsafe { Shell_NotifyIconW(NIM_ADD, &mut nid) != 0 }
}

fn update_tray_tooltip(hwnd: Hwnd, icon: HIcon, tooltip: &str) {
    let mut nid = build_notify_icon_data(hwnd, icon, tooltip, NIF_TIP);
    let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &mut nid) };
}

fn delete_tray_icon(hwnd: Hwnd) {
    let mut nid = build_notify_icon_data(hwnd, ptr::null_mut(), "", 0);
    let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &mut nid) };
}

fn show_context_menu(hwnd: Hwnd) -> usize {
    let hmenu = unsafe { CreatePopupMenu() };
    if hmenu.is_null() {
        return 0;
    }
    let _menu_guard = MenuGuard(hmenu);

    let up_w = encode_utf16_nul("Brightness +10");
    let down_w = encode_utf16_nul("Brightness -10");
    let quit_w = encode_utf16_nul("Quit");

    unsafe {
        AppendMenuW(hmenu, MF_STRING, MENU_BRIGHTNESS_UP, up_w.as_ptr());
        AppendMenuW(hmenu, MF_STRING, MENU_BRIGHTNESS_DOWN, down_w.as_ptr());
        AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null());
        AppendMenuW(hmenu, MF_STRING, MENU_QUIT, quit_w.as_ptr());
    }

    let mut pt = Point::default();
    let _ = unsafe { GetCursorPos(&mut pt) };
    let _ = unsafe { SetForegroundWindow(hwnd) };

    let selected = unsafe {
        TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            ptr::null(),
        )
    };
    let _ = unsafe { PostMessageW(hwnd, WM_NULL, 0, 0) };

    selected as usize
}

fn execute_adjust(hwnd: Hwnd, state_ptr: *mut ResidentState, action: HotkeyAction, delta: i32) {
    let summary = match ddc::adjust_all(action.vcp_code(), delta) {
        Ok(report) => format_action_summary(action, &report),
        Err(err) => format!("{} error: {err}", action.label()),
    };

    let (icon, tooltip) = unsafe {
        let state = &mut *state_ptr;
        state.last_result = Some(summary);
        (state.icon, state.tooltip())
    };
    update_tray_tooltip(hwnd, icon, &tooltip);
}

unsafe extern "system" fn wnd_proc(
    hwnd: Hwnd,
    msg: u32,
    w_param: WParam,
    l_param: LParam,
) -> LResult {
    let state_ptr = get_window_user_data(hwnd) as *mut ResidentState;
    if state_ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, w_param, l_param) };
    }

    if msg == WM_HOTKEY {
        let id = w_param as i32;
        let matched = unsafe {
            let state = &*state_ptr;
            state
                .registered_hotkeys
                .iter()
                .find(|hk| hk.id == id)
                .map(|hk| (hk.action, hk.delta))
        };
        if let Some((action, delta)) = matched {
            execute_adjust(hwnd, state_ptr, action, delta);
        }
        return 0;
    }

    if msg == WM_TRAYICON {
        let mouse_msg = (l_param as u32) & 0xFFFF;
        if mouse_msg == WM_RBUTTONUP {
            match show_context_menu(hwnd) {
                MENU_BRIGHTNESS_UP => {
                    execute_adjust(hwnd, state_ptr, HotkeyAction::Brightness, 10);
                }
                MENU_BRIGHTNESS_DOWN => {
                    execute_adjust(hwnd, state_ptr, HotkeyAction::Brightness, -10);
                }
                MENU_QUIT => unsafe {
                    PostQuitMessage(0);
                },
                _ => {}
            }
        }
        return 0;
    }

    if msg == WM_DESTROY {
        unsafe {
            PostQuitMessage(0);
        }
        return 0;
    }

    let taskbar_msg = unsafe { (*state_ptr).taskbar_created_msg };
    if taskbar_msg != 0 && msg == taskbar_msg {
        let (icon, tooltip) = unsafe {
            let state = &*state_ptr;
            (state.icon, state.tooltip())
        };
        let _ = add_tray_icon(hwnd, icon, &tooltip);
        return 0;
    }

    unsafe { DefWindowProcW(hwnd, msg, w_param, l_param) }
}

fn set_window_user_data(hwnd: Hwnd, value: isize) {
    #[cfg(target_pointer_width = "64")]
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, value);
    }
    #[cfg(target_pointer_width = "32")]
    unsafe {
        SetWindowLongW(hwnd, GWLP_USERDATA, value as i32);
    }
}

fn get_window_user_data(hwnd: Hwnd) -> isize {
    #[cfg(target_pointer_width = "64")]
    unsafe {
        GetWindowLongPtrW(hwnd, GWLP_USERDATA)
    }
    #[cfg(target_pointer_width = "32")]
    unsafe {
        GetWindowLongW(hwnd, GWLP_USERDATA) as isize
    }
}

fn encode_utf16_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win32_struct_sizes_match_sdk() {
        assert_eq!(mem::size_of::<Point>(), 8);
        assert_eq!(mem::size_of::<Guid>(), 16);

        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(mem::size_of::<Msg>(), 48);
            assert_eq!(mem::size_of::<WndClassExW>(), 80);
            assert_eq!(mem::size_of::<NotifyIconDataW>(), 976);
        }

        #[cfg(target_pointer_width = "32")]
        {
            assert_eq!(mem::size_of::<Msg>(), 28);
            assert_eq!(mem::size_of::<WndClassExW>(), 48);
            assert_eq!(mem::size_of::<NotifyIconDataW>(), 956);
        }
    }
}
