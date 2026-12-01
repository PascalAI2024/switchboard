import type { LightingControllerView, RgbColor } from "./types";

export type ControllerColorSummary =
  | { kind: "empty" }
  | { kind: "mixed" }
  | { kind: "uniform"; color: RgbColor; hex: string };

const HEX_COLOR_PATTERN = /^[0-9a-fA-F]{6}$/;

function clampChannel(value: number): number {
  if (!Number.isFinite(value)) {
    return 0;
  }
  return Math.min(255, Math.max(0, Math.round(value)));
}

function formatByteHex(value: number): string {
  return clampChannel(value).toString(16).toUpperCase().padStart(2, "0");
}

export function parseRgbHex(input: string): RgbColor | null {
  const trimmed = input.trim();
  const digits = trimmed.startsWith("#") ? trimmed.slice(1) : trimmed;
  if (!HEX_COLOR_PATTERN.test(digits)) {
    return null;
  }
  return {
    r: Number.parseInt(digits.slice(0, 2), 16),
    g: Number.parseInt(digits.slice(2, 4), 16),
    b: Number.parseInt(digits.slice(4, 6), 16),
  };
}

export function formatRgbHex(color: RgbColor): string {
  return `#${formatByteHex(color.r)}${formatByteHex(color.g)}${formatByteHex(color.b)}`;
}

export function normalizeRgbHex(input: string): string | null {
  const parsed = parseRgbHex(input);
  return parsed === null ? null : formatRgbHex(parsed);
}

export function rgbEquals(a: RgbColor, b: RgbColor): boolean {
  return a.r === b.r && a.g === b.g && a.b === b.b;
}

export function detectUniformColor(colors: readonly RgbColor[]): RgbColor | null {
  if (colors.length === 0) {
    return null;
  }
  const first = colors[0];
  for (let i = 1; i < colors.length; i += 1) {
    if (!rgbEquals(first, colors[i])) {
      return null;
    }
  }
  return first;
}

export function summarizeControllerColor(colors: readonly RgbColor[]): ControllerColorSummary {
  if (colors.length === 0) {
    return { kind: "empty" };
  }
  const uniform = detectUniformColor(colors);
  if (uniform === null) {
    return { kind: "mixed" };
  }
  return {
    kind: "uniform",
    color: uniform,
    hex: formatRgbHex(uniform),
  };
}

export function formatLedCount(count: number): string {
  return count === 1 ? "1 LED" : `${count} LEDs`;
}

export function formatLightingRailMeta(controller: LightingControllerView): string {
  return `${controller.deviceType} · ${formatLedCount(controller.ledCount)}`;
}

export function formatLightingHeaderMeta(controller: LightingControllerView): string {
  const parts: string[] = [];
  const vendor = controller.vendor.trim();
  if (vendor.length > 0) {
    parts.push(vendor);
  }
  parts.push(controller.deviceType);
  parts.push(formatLedCount(controller.ledCount));
  if (controller.zones.length > 0) {
    const zoneLabel = controller.zones.length === 1 ? "1 zone" : `${controller.zones.length} zones`;
    parts.push(zoneLabel);
  }
  return parts.join(" · ");
}
