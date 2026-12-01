import type { CapabilityView, EnumOptionView } from "./types";

export type ControlKind = "range" | "segmented" | "select" | "switch" | "text";

export type ValueProvenance = "loading" | "device" | "session" | "unknown";

export const SEGMENTED_MAX_VALUES = 6;

const ACRONYMS = new Set(["dpi", "hz", "id", "led", "lod", "rgb", "usb"]);

export function controlFor(capability: CapabilityView): ControlKind {
  if (!capability.writable) {
    return "text";
  }

  switch (capability.kind) {
    case "range":
      return "range";
    case "enum":
      return (capability.values?.length ?? 0) <= SEGMENTED_MAX_VALUES ? "segmented" : "select";
    case "toggle":
      return "switch";
  }
}

export function snapToStep(value: number, min: number, max: number, step: number): number {
  if (max <= min || !Number.isFinite(value)) {
    return min;
  }

  const safeStep = Number.isFinite(step) && step > 0 ? step : 1;
  const maxSteps = Math.floor((max - min) / safeStep);
  const clamped = Math.min(Math.max(value, min), max);
  const index = Math.min(Math.max(Math.round((clamped - min) / safeStep), 0), maxSteps);
  return min + index * safeStep;
}

export function formatCapabilityLabel(id: string, explicitLabel?: string | null): string {
  const trimmed = explicitLabel?.trim();
  if (trimmed) {
    return trimmed;
  }

  const words = id
    .split(/[_\-\s]+/)
    .filter((part) => part.length > 0)
    .map((part, index) => {
      const lower = part.toLowerCase();
      if (ACRONYMS.has(lower)) {
        return lower.toUpperCase();
      }
      if (index === 0) {
        return lower.charAt(0).toUpperCase() + lower.slice(1);
      }
      return lower;
    });

  return words.length > 0 ? words.join(" ") : id;
}

export function formatEnumOptionLabel(
  option: Pick<EnumOptionView, "value"> & { label?: string | null },
  unit?: string | null,
): string {
  const explicit = option.label?.trim();
  if (explicit) {
    return explicit;
  }
  const cleanUnit = unit?.trim();
  return cleanUnit ? `${option.value} ${cleanUnit}` : String(option.value);
}

export function formatCapabilityValue(capability: CapabilityView, value: number | null): string {
  if (value === null) {
    return "—";
  }

  if (capability.kind === "toggle") {
    return value === 1 ? "On" : "Off";
  }

  if (capability.kind === "enum") {
    const match = capability.values?.find((entry) => entry.value === value);
    if (match) {
      return match.label;
    }
  }

  const cleanUnit = capability.unit?.trim();
  return cleanUnit ? `${value} ${cleanUnit}` : String(value);
}

export function formatProvenance(provenance: ValueProvenance): string {
  switch (provenance) {
    case "loading":
      return "reading from device…";
    case "device":
      return "read from device";
    case "session":
      return "set by Switchboard";
    case "unknown":
      return "device does not report this";
  }
}

export function formatHex16(value: number): string {
  return `0x${value.toString(16).toUpperCase().padStart(4, "0")}`;
}

export function formatVidPid(vendorId: number, productId: number): string {
  return `${formatHex16(vendorId)}:${formatHex16(productId)}`;
}

export function formatError(err: unknown): string {
  if (err instanceof Error) {
    return err.message;
  }
  if (typeof err === "string") {
    return err;
  }
  return String(err);
}
