import { formatHex16 } from "./capabilities";
import type { MonitorView, ResidentStatus, SetAllMonitorsResult, VcpValue } from "./types";

export const VCP_BRIGHTNESS = 0x10;
export const VCP_CONTRAST = 0x12;
export const VCP_INPUT_SOURCE = 0x60;

export const RESIDENT_CONFIG_PATH = "%APPDATA%\\Switchboard\\resident.json";

export interface ResidentHotkeyDoc {
  keys: string;
  action: string;
}

export const DEFAULT_RESIDENT_HOTKEYS: readonly ResidentHotkeyDoc[] = [
  { keys: "Ctrl+Alt+Up", action: "Brightness +10" },
  { keys: "Ctrl+Alt+Down", action: "Brightness -10" },
  { keys: "Ctrl+Alt+Shift+Up", action: "Brightness +2" },
  { keys: "Ctrl+Alt+Shift+Down", action: "Brightness -2" },
];

export function formatMonitorCode(manufacturer: string, productCode: number): string {
  const mfg = manufacturer.trim().toUpperCase();
  const hex = formatHex16(productCode);
  return mfg ? `${mfg} ${hex}` : hex;
}

export function formatMonitorRailMeta(monitor: MonitorView): string {
  const code = formatMonitorCode(monitor.manufacturer, monitor.productCode);
  return monitor.ddc ? code : `${code} · no DDC/CI`;
}

export function formatMonitorHeaderMeta(monitor: MonitorView): string {
  const parts = [formatMonitorCode(monitor.manufacturer, monitor.productCode), monitor.id];
  if (monitor.primary) {
    parts.push("primary");
  }
  if (!monitor.ddc) {
    parts.push("no DDC/CI");
  }
  return parts.join(" · ");
}

export function formatAllMonitorsCount(monitors: readonly MonitorView[]): string {
  const total = monitors.length;
  if (total === 0) {
    return "No displays";
  }
  const ddcCount = monitors.filter((item) => item.ddc).length;
  const label = total === 1 ? "display" : "displays";
  if (ddcCount === total) {
    return `${total} ${label}`;
  }
  return `${total} ${label} (${ddcCount} DDC/CI)`;
}

export function formatInputSwitchPrompt(monitorName: string, inputLabel: string): string {
  return (
    `Switch ${monitorName} to ${inputLabel}? ` +
    "This screen goes dark if nothing is connected there."
  );
}

export function formatResidentStatusText(status: ResidentStatus | null, loading: boolean): string {
  if (loading && status === null) {
    return "Checking status…";
  }
  if (status === null) {
    return "Status unavailable";
  }
  if (!status.installed) {
    return "Not installed with this build";
  }
  return status.running ? "Running" : "Not running";
}

export function valueToPercent(reading: VcpValue | null): number | null {
  if (reading === null || reading.max <= 0) {
    return null;
  }
  const clamped = Math.min(Math.max(reading.current, 0), reading.max);
  return Math.round((clamped * 100) / reading.max);
}

export function consensusPercent(readings: ReadonlyArray<VcpValue | null>): number | null {
  let agreed: number | null = null;
  for (const reading of readings) {
    const pct = valueToPercent(reading);
    if (pct === null) {
      return null;
    }
    if (agreed === null) {
      agreed = pct;
    } else if (agreed !== pct) {
      return null;
    }
  }
  return agreed;
}

export function formatAllMonitorsWriteSummary(result: SetAllMonitorsResult): string {
  const count = result.results.length;
  if (count === 0) {
    return "no monitors updated";
  }
  return count === 1 ? "set by Switchboard (1 monitor)" : `set by Switchboard (${count} monitors)`;
}
