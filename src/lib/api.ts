import { invoke } from "@tauri-apps/api/core";
import type {
  DeviceView,
  HidDeviceInfo,
  LightingControllerView,
  LightingStatus,
  ModuleDiagnostic,
  MonitorState,
  MonitorView,
  ResidentStatus,
  SetAllMonitorsResult,
  VcpValue,
  WriteResult,
} from "./types";

export function listHidDevices(): Promise<HidDeviceInfo[]> {
  return invoke<HidDeviceInfo[]>("list_hid_devices");
}

export function listDevices(): Promise<DeviceView[]> {
  return invoke<DeviceView[]>("list_devices");
}

export function listDiagnostics(): Promise<ModuleDiagnostic[]> {
  return invoke<ModuleDiagnostic[]>("list_diagnostics");
}

export function readCapability(key: string, cap: string): Promise<number | null> {
  return invoke<number | null>("read_capability", { key, cap });
}

export function writeCapability(key: string, cap: string, value: number): Promise<WriteResult> {
  return invoke<WriteResult>("write_capability", { key, cap, value });
}

export function listMonitors(): Promise<MonitorView[]> {
  return invoke<MonitorView[]>("list_monitors");
}

export function readMonitor(id: string): Promise<MonitorState> {
  return invoke<MonitorState>("read_monitor", { id });
}

export function setMonitorVcp(
  id: string,
  code: number,
  value: number,
  allowInputSwitch: boolean,
): Promise<VcpValue> {
  return invoke<VcpValue>("set_monitor_vcp", { id, code, value, allowInputSwitch });
}

export function setAllMonitors(code: number, value: number): Promise<SetAllMonitorsResult> {
  return invoke<SetAllMonitorsResult>("set_all_monitors", { code, value });
}

export function residentStatus(): Promise<ResidentStatus> {
  return invoke<ResidentStatus>("resident_status");
}

export function startResident(): Promise<void> {
  return invoke<void>("start_resident");
}

export function stopResident(): Promise<void> {
  return invoke<void>("stop_resident");
}

export function setResidentAutostart(enabled: boolean): Promise<void> {
  return invoke<void>("set_resident_autostart", { enabled });
}

export function lightingStatus(): Promise<LightingStatus> {
  return invoke<LightingStatus>("lighting_status");
}

export function setLightingColor(index: number, rgbHex: string): Promise<LightingControllerView> {
  return invoke<LightingControllerView>("set_lighting_color", { index, rgbHex });
}

export function lightingProfiles(): Promise<string[]> {
  return invoke<string[]>("lighting_profiles");
}

export function loadLightingProfile(name: string): Promise<void> {
  return invoke<void>("load_lighting_profile", { name });
}

export function openOpenRgbDownload(): Promise<void> {
  return invoke<void>("open_openrgb_download");
}
