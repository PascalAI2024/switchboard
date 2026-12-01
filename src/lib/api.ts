import { invoke } from "@tauri-apps/api/core";
import type { DeviceView, HidDeviceInfo, ModuleDiagnostic, WriteResult } from "./types";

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
