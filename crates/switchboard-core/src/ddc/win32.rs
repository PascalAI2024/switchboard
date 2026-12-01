//! Direct Win32 FFI backend for DDC/CI (`dxva2`), display enumeration (`user32`),
//! and EDID registry reads (`advapi32`).
//!
//! Physical monitor handles are re-opened per call (handles go stale on display
//! mode or topology changes) and released deterministically via the RAII
//! [`PhysicalMonitors`] guard calling `DestroyPhysicalMonitors`.

use std::collections::HashMap;
use std::ffi::c_void;
use std::io;
use std::mem;
use std::ptr;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use super::edid::{EdidInfo, parse_edid};
use super::vcp::{VCP_BRIGHTNESS, is_read_only_code};
use super::{
    DdcError, DisplayDeviceInterface, MonitorInfo, VcpValue, edid_registry_subkey,
    format_monitor_id, parse_display_device_interface, parse_hwid, sanitize_display_device,
    sort_monitors,
};

type Handle = *mut c_void;
type HMonitor = *mut c_void;
type Hdc = *mut c_void;
type HKey = *mut c_void;
type LParam = isize;

type MonitorEnumProc = Option<unsafe extern "system" fn(HMonitor, Hdc, *mut Rect, LParam) -> i32>;

const TRUE: i32 = 1;
const CCHDEVICENAME: usize = 32;
const MONITORINFOF_PRIMARY: u32 = 0x0000_0001;
const EDD_GET_DEVICE_INTERFACE_NAME: u32 = 0x0000_0001;
const DISPLAY_DEVICE_ACTIVE: u32 = 0x0000_0001;
const PHYSICAL_MONITOR_DESCRIPTION_SIZE: usize = 128;
const RRF_RT_REG_BINARY: u32 = 0x0000_0008;
const ERROR_SUCCESS: i32 = 0;
const MAX_EDID_BYTES: usize = 65_536;

/// `((HKEY)(ULONG_PTR)((LONG)0x80000002))` from Windows SDK `winreg.h`.
const HKEY_LOCAL_MACHINE: HKey =
    ptr::without_provenance_mut((0x8000_0002u32 as i32 as isize) as usize);

/// Minimum delay enforced between consecutive DDC/CI commands to the same monitor.
const MIN_COMMAND_INTERVAL: Duration = Duration::from_millis(50);

/// Delay before retrying a failed DDC/CI call.
const RETRY_DELAY: Duration = Duration::from_millis(100);

/// Attempts for VCP reads and writes. Monitors drop DDC/CI replies now and then (the LG
/// ULTRAGEAR here answered roughly one read in a dozen with an invalid command field), and
/// ddcutil retries such transfers several times for the same reason. Writes set absolute
/// values, so repeating one is safe.
const VCP_ATTEMPTS: u32 = 4;

/// Attempts for the capabilities string: slow, and monitors that lack it (the Dell S2715H)
/// fail every time, so a second try is enough.
const CAPABILITIES_ATTEMPTS: u32 = 2;

static LAST_COMMAND_AT: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[allow(dead_code)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[allow(dead_code)]
struct MonitorInfoExW {
    cb_size: u32,
    rc_monitor: Rect,
    rc_work: Rect,
    dw_flags: u32,
    sz_device: [u16; CCHDEVICENAME],
}

#[repr(C)]
#[allow(dead_code)]
struct DisplayDeviceW {
    cb: u32,
    device_name: [u16; 32],
    device_string: [u16; 128],
    state_flags: u32,
    device_id: [u16; 128],
    device_key: [u16; 128],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PhysicalMonitor {
    handle: Handle,
    description: [u16; PHYSICAL_MONITOR_DESCRIPTION_SIZE],
}

#[link(name = "user32")]
unsafe extern "system" {
    fn EnumDisplayMonitors(
        hdc: Hdc,
        lprc_clip: *const Rect,
        lpfn_enum: MonitorEnumProc,
        dw_data: LParam,
    ) -> i32;

    fn GetMonitorInfoW(hmonitor: HMonitor, lpmi: *mut MonitorInfoExW) -> i32;

    fn EnumDisplayDevicesW(
        lp_device: *const u16,
        i_dev_num: u32,
        lp_display_device: *mut DisplayDeviceW,
        dw_flags: u32,
    ) -> i32;
}

#[link(name = "dxva2")]
unsafe extern "system" {
    fn GetNumberOfPhysicalMonitorsFromHMONITOR(
        hmonitor: HMonitor,
        pdw_number_of_physical_monitors: *mut u32,
    ) -> i32;

    fn GetPhysicalMonitorsFromHMONITOR(
        hmonitor: HMonitor,
        dw_physical_monitor_array_size: u32,
        p_physical_monitor_array: *mut PhysicalMonitor,
    ) -> i32;

    fn DestroyPhysicalMonitors(
        dw_physical_monitor_array_size: u32,
        p_physical_monitor_array: *mut PhysicalMonitor,
    ) -> i32;

    fn GetVCPFeatureAndVCPFeatureReply(
        hmonitor: Handle,
        b_vcp_code: u8,
        pvct: *mut u32,
        pdw_current_value: *mut u32,
        pdw_maximum_value: *mut u32,
    ) -> i32;

    fn SetVCPFeature(hmonitor: Handle, b_vcp_code: u8, dw_new_value: u32) -> i32;

    fn GetCapabilitiesStringLength(
        hmonitor: Handle,
        pdw_capabilities_string_length_in_characters: *mut u32,
    ) -> i32;

    fn CapabilitiesRequestAndCapabilitiesReply(
        hmonitor: Handle,
        psz_ascii_capabilities_string: *mut u8,
        dw_capabilities_string_length_in_characters: u32,
    ) -> i32;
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
}

/// RAII guard for handles acquired via `GetPhysicalMonitorsFromHMONITOR`.
struct PhysicalMonitors(Vec<PhysicalMonitor>);

impl PhysicalMonitors {
    fn as_slice(&self) -> &[PhysicalMonitor] {
        &self.0
    }
}

impl Drop for PhysicalMonitors {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            unsafe {
                DestroyPhysicalMonitors(self.0.len() as u32, self.0.as_mut_ptr());
            }
        }
    }
}

struct MonitorIdentity {
    id: String,
    name: String,
    manufacturer: String,
    product_code: u16,
}

pub(super) fn list_monitors() -> Result<Vec<MonitorInfo>, DdcError> {
    let hmonitors = enumerate_hmonitors()?;
    let mut results = Vec::new();

    for hmon in hmonitors {
        let (display_device, primary) = match get_monitor_info(hmon) {
            Ok(info) => info,
            Err(_) => continue,
        };
        let interfaces = enum_monitor_interfaces(&display_device);
        let phys = match get_physical_monitors(hmon) {
            Ok(p) => p,
            Err(_) => continue,
        };

        for (phys_idx, pm) in phys.as_slice().iter().enumerate() {
            let phys_desc = decode_utf16_nul(&pm.description);
            let identity = build_identity(
                &display_device,
                interfaces.get(phys_idx),
                phys_idx,
                &phys_desc,
            );

            // Probe VCP 0x10 (brightness) to determine DDC/CI support; retry once after 100 ms.
            pace_monitor(&identity.id);
            let first = get_vcp_raw(pm.handle, VCP_BRIGHTNESS);
            record_command(&identity.id);
            let ddc = match first {
                Ok(_) => true,
                Err(_) => {
                    thread::sleep(RETRY_DELAY);
                    let second = get_vcp_raw(pm.handle, VCP_BRIGHTNESS);
                    record_command(&identity.id);
                    second.is_ok()
                }
            };

            results.push(MonitorInfo {
                id: identity.id,
                name: identity.name,
                manufacturer: identity.manufacturer,
                product_code: identity.product_code,
                display_device: display_device.clone(),
                primary,
                ddc,
            });
        }
    }

    sort_monitors(&mut results);
    Ok(results)
}

pub(super) fn get_vcp(id: &str, code: u8) -> Result<VcpValue, DdcError> {
    run_with_retry(id, VCP_ATTEMPTS, || {
        let (phys, idx) = open_monitor_by_id(id)?;
        let handle = phys.as_slice()[idx].handle;
        get_vcp_raw(handle, code)
    })
}

pub(super) fn set_vcp(id: &str, code: u8, value: u16) -> Result<(), DdcError> {
    if is_read_only_code(code) {
        return Err(DdcError::ReadOnlyCode(code));
    }

    run_with_retry(id, VCP_ATTEMPTS, || {
        let (phys, idx) = open_monitor_by_id(id)?;
        let handle = phys.as_slice()[idx].handle;
        set_vcp_raw(handle, code, value)
    })
}

pub(super) fn capabilities(id: &str) -> Result<Option<String>, DdcError> {
    // Verify the target monitor exists before attempting capabilities (which may return None).
    match run_with_retry(id, CAPABILITIES_ATTEMPTS, || {
        let (phys, idx) = open_monitor_by_id(id)?;
        let handle = phys.as_slice()[idx].handle;
        get_capabilities_raw(handle)
    }) {
        Ok(caps) => Ok(caps),
        Err(DdcError::MonitorNotFound(msg)) => Err(DdcError::MonitorNotFound(msg)),
        Err(_) => Ok(None),
    }
}

fn command_times() -> &'static Mutex<HashMap<String, Instant>> {
    LAST_COMMAND_AT.get_or_init(|| Mutex::new(HashMap::new()))
}

fn pace_monitor(id: &str) {
    let wait = {
        let map = command_times().lock().unwrap_or_else(|e| e.into_inner());
        map.get(id)
            .and_then(|last| MIN_COMMAND_INTERVAL.checked_sub(last.elapsed()))
            .filter(|d| !d.is_zero())
    };
    if let Some(dur) = wait {
        thread::sleep(dur);
    }
}

fn record_command(id: &str) {
    let mut map = command_times().lock().unwrap_or_else(|e| e.into_inner());
    map.insert(id.to_owned(), Instant::now());
}

/// Run `op` up to `attempts` times, pacing commands per monitor and sleeping
/// [`RETRY_DELAY`] between failures. A missing monitor is never retried.
fn run_with_retry<T, F>(id: &str, attempts: u32, mut op: F) -> Result<T, DdcError>
where
    F: FnMut() -> Result<T, DdcError>,
{
    pace_monitor(id);
    let mut result = op();
    record_command(id);
    for _ in 1..attempts.max(1) {
        match result {
            Ok(_) | Err(DdcError::MonitorNotFound(_)) => break,
            Err(_) => {
                thread::sleep(RETRY_DELAY);
                result = op();
                record_command(id);
            }
        }
    }
    result
}

fn open_monitor_by_id(target_id: &str) -> Result<(PhysicalMonitors, usize), DdcError> {
    let hmonitors = enumerate_hmonitors()?;

    for hmon in hmonitors {
        let (display_device, _primary) = match get_monitor_info(hmon) {
            Ok(info) => info,
            Err(_) => continue,
        };
        let interfaces = enum_monitor_interfaces(&display_device);
        let phys = match get_physical_monitors(hmon) {
            Ok(p) => p,
            Err(_) => continue,
        };

        for (phys_idx, pm) in phys.as_slice().iter().enumerate() {
            let phys_desc = decode_utf16_nul(&pm.description);
            let identity = build_identity(
                &display_device,
                interfaces.get(phys_idx),
                phys_idx,
                &phys_desc,
            );
            if identity.id == target_id {
                return Ok((phys, phys_idx));
            }
        }
    }

    Err(DdcError::MonitorNotFound(target_id.to_owned()))
}

fn build_identity(
    display_device: &str,
    iface: Option<&DisplayDeviceInterface>,
    phys_idx: usize,
    phys_desc: &str,
) -> MonitorIdentity {
    let edid: Option<EdidInfo> = iface
        .and_then(|i| read_edid_from_registry(&i.hwid, &i.instance))
        .and_then(|raw| parse_edid(&raw).ok());

    let (manufacturer, product_code) = if let Some(e) = &edid {
        (e.manufacturer.clone(), e.product_code)
    } else if let Some((mfg, code)) = iface.and_then(|i| parse_hwid(&i.hwid)) {
        (mfg, code)
    } else {
        ("UNK".to_owned(), 0u16)
    };

    let instance = match iface {
        Some(i) => i.instance.clone(),
        None => format!("{}-{phys_idx}", sanitize_display_device(display_device)),
    };

    let id = format_monitor_id(&manufacturer, product_code, &instance);

    let name = edid
        .and_then(|e| e.name)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let trimmed = phys_desc.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        })
        .unwrap_or_else(|| format!("{manufacturer}{product_code:04X}"));

    MonitorIdentity {
        id,
        name,
        manufacturer,
        product_code,
    }
}

fn enumerate_hmonitors() -> Result<Vec<HMonitor>, DdcError> {
    unsafe extern "system" fn callback(
        hmonitor: HMonitor,
        _hdc: Hdc,
        _lprect: *mut Rect,
        lparam: LParam,
    ) -> i32 {
        let monitors = unsafe { &mut *(lparam as *mut Vec<HMonitor>) };
        monitors.push(hmonitor);
        TRUE
    }

    let mut monitors: Vec<HMonitor> = Vec::new();
    let userdata = ptr::from_mut(&mut monitors) as LParam;
    let ok = unsafe { EnumDisplayMonitors(ptr::null_mut(), ptr::null(), Some(callback), userdata) };
    if ok == 0 {
        return Err(DdcError::Win32 {
            op: "EnumDisplayMonitors",
            source: io::Error::last_os_error(),
        });
    }
    Ok(monitors)
}

fn get_monitor_info(hmonitor: HMonitor) -> Result<(String, bool), DdcError> {
    let mut info = MonitorInfoExW {
        cb_size: mem::size_of::<MonitorInfoExW>() as u32,
        rc_monitor: Rect::default(),
        rc_work: Rect::default(),
        dw_flags: 0,
        sz_device: [0; CCHDEVICENAME],
    };

    let ok = unsafe { GetMonitorInfoW(hmonitor, &mut info) };
    if ok == 0 {
        return Err(DdcError::Win32 {
            op: "GetMonitorInfoW",
            source: io::Error::last_os_error(),
        });
    }

    let device = decode_utf16_nul(&info.sz_device);
    let primary = (info.dw_flags & MONITORINFOF_PRIMARY) != 0;
    Ok((device, primary))
}

fn enum_monitor_interfaces(display_device: &str) -> Vec<DisplayDeviceInterface> {
    let device_w = encode_utf16_nul(display_device);
    let mut active = Vec::new();
    let mut all = Vec::new();

    let mut idx: u32 = 0;
    loop {
        let mut dd = DisplayDeviceW {
            cb: mem::size_of::<DisplayDeviceW>() as u32,
            device_name: [0; 32],
            device_string: [0; 128],
            state_flags: 0,
            device_id: [0; 128],
            device_key: [0; 128],
        };

        let ok = unsafe {
            EnumDisplayDevicesW(
                device_w.as_ptr(),
                idx,
                &mut dd,
                EDD_GET_DEVICE_INTERFACE_NAME,
            )
        };
        if ok == 0 {
            break;
        }
        idx = idx.saturating_add(1);

        let device_id = decode_utf16_nul(&dd.device_id);
        if let Some(parsed) = parse_display_device_interface(&device_id) {
            if (dd.state_flags & DISPLAY_DEVICE_ACTIVE) != 0 {
                active.push(parsed.clone());
            }
            all.push(parsed);
        }
    }

    if !active.is_empty() { active } else { all }
}

fn read_edid_from_registry(hwid: &str, instance: &str) -> Option<Vec<u8>> {
    let subkey = encode_utf16_nul(&edid_registry_subkey(hwid, instance));
    let value_name = encode_utf16_nul("EDID");

    let mut len: u32 = 0;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            value_name.as_ptr(),
            RRF_RT_REG_BINARY,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut len,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }

    let size = len as usize;
    if !(super::edid::EDID_BASE_BLOCK_LEN..=MAX_EDID_BYTES).contains(&size) {
        return None;
    }

    let mut buf = vec![0u8; size];
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            subkey.as_ptr(),
            value_name.as_ptr(),
            RRF_RT_REG_BINARY,
            ptr::null_mut(),
            buf.as_mut_ptr().cast::<c_void>(),
            &mut len,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }

    buf.truncate(len as usize);
    Some(buf)
}

fn get_physical_monitors(hmonitor: HMonitor) -> Result<PhysicalMonitors, DdcError> {
    let mut count: u32 = 0;
    let ok = unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(hmonitor, &mut count) };
    if ok == 0 {
        return Err(DdcError::Win32 {
            op: "GetNumberOfPhysicalMonitorsFromHMONITOR",
            source: io::Error::last_os_error(),
        });
    }

    if count == 0 {
        return Ok(PhysicalMonitors(Vec::new()));
    }

    let mut raw = vec![
        PhysicalMonitor {
            handle: ptr::null_mut(),
            description: [0; PHYSICAL_MONITOR_DESCRIPTION_SIZE],
        };
        count as usize
    ];

    let ok = unsafe { GetPhysicalMonitorsFromHMONITOR(hmonitor, count, raw.as_mut_ptr()) };
    if ok == 0 {
        return Err(DdcError::Win32 {
            op: "GetPhysicalMonitorsFromHMONITOR",
            source: io::Error::last_os_error(),
        });
    }

    Ok(PhysicalMonitors(raw))
}

fn get_vcp_raw(handle: Handle, code: u8) -> Result<VcpValue, DdcError> {
    let mut vct: u32 = 0;
    let mut current: u32 = 0;
    let mut max: u32 = 0;

    let ok =
        unsafe { GetVCPFeatureAndVCPFeatureReply(handle, code, &mut vct, &mut current, &mut max) };
    if ok == 0 {
        return Err(DdcError::Win32 {
            op: "GetVCPFeatureAndVCPFeatureReply",
            source: io::Error::last_os_error(),
        });
    }

    Ok(VcpValue {
        current: (current & 0xFFFF) as u16,
        max: (max & 0xFFFF) as u16,
    })
}

fn set_vcp_raw(handle: Handle, code: u8, value: u16) -> Result<(), DdcError> {
    let ok = unsafe { SetVCPFeature(handle, code, u32::from(value)) };
    if ok == 0 {
        return Err(DdcError::Win32 {
            op: "SetVCPFeature",
            source: io::Error::last_os_error(),
        });
    }
    Ok(())
}

fn get_capabilities_raw(handle: Handle) -> Result<Option<String>, DdcError> {
    let mut len: u32 = 0;
    let ok = unsafe { GetCapabilitiesStringLength(handle, &mut len) };
    if ok == 0 {
        return Err(DdcError::Win32 {
            op: "GetCapabilitiesStringLength",
            source: io::Error::last_os_error(),
        });
    }
    if !(1..=1_048_576).contains(&len) {
        return Ok(None);
    }

    let mut buf = vec![0u8; len as usize];
    let ok = unsafe { CapabilitiesRequestAndCapabilitiesReply(handle, buf.as_mut_ptr(), len) };
    if ok == 0 {
        return Err(DdcError::Win32 {
            op: "CapabilitiesRequestAndCapabilitiesReply",
            source: io::Error::last_os_error(),
        });
    }

    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let text = String::from_utf8_lossy(&buf[..end]).trim().to_owned();
    if text.is_empty() {
        Ok(None)
    } else {
        Ok(Some(text))
    }
}

fn encode_utf16_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn decode_utf16_nul(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win32_struct_sizes_match_sdk() {
        assert_eq!(mem::size_of::<Rect>(), 16);
        assert_eq!(mem::size_of::<MonitorInfoExW>(), 104);
        assert_eq!(mem::size_of::<DisplayDeviceW>(), 840);
        assert_eq!(
            mem::size_of::<PhysicalMonitor>(),
            mem::size_of::<Handle>() + 256
        );
    }

    fn flaky() -> DdcError {
        DdcError::Win32 {
            op: "GetVCPFeatureAndVCPFeatureReply",
            source: std::io::Error::other("invalid command field"),
        }
    }

    #[test]
    fn retry_recovers_from_transient_failures_within_the_attempt_budget() {
        let mut calls = 0;
        let result = run_with_retry("TEST-retry-recovers", VCP_ATTEMPTS, || {
            calls += 1;
            if calls < 3 { Err(flaky()) } else { Ok(42u16) }
        });
        assert_eq!(result.unwrap(), 42);
        assert_eq!(calls, 3);
    }

    #[test]
    fn retry_gives_up_after_the_attempt_budget() {
        let mut calls = 0;
        let result: Result<u16, DdcError> = run_with_retry("TEST-retry-gives-up", 2, || {
            calls += 1;
            Err(flaky())
        });
        assert!(result.is_err());
        assert_eq!(calls, 2);
    }

    #[test]
    fn retry_never_repeats_a_missing_monitor() {
        let mut calls = 0;
        let result: Result<u16, DdcError> =
            run_with_retry("TEST-retry-missing", VCP_ATTEMPTS, || {
                calls += 1;
                Err(DdcError::MonitorNotFound("TEST".to_owned()))
            });
        assert!(matches!(result, Err(DdcError::MonitorNotFound(_))));
        assert_eq!(calls, 1);
    }
}
