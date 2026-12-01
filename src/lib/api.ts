import { invoke } from "@tauri-apps/api/core";
import type { HidDeviceInfo } from "./types";

export function listHidDevices(): Promise<HidDeviceInfo[]> {
  return invoke<HidDeviceInfo[]>("list_hid_devices");
}
