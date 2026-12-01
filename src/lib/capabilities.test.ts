import { expect, test } from "bun:test";
import {
  controlFor,
  formatCapabilityLabel,
  formatCapabilityValue,
  formatEnumOptionLabel,
  formatProvenance,
  formatVidPid,
  snapToStep,
} from "./capabilities";
import type { CapabilityView, EnumOptionView } from "./types";

function makeCap(overrides: Partial<CapabilityView> = {}): CapabilityView {
  return {
    id: "dpi",
    label: "DPI",
    kind: "range",
    unit: "DPI",
    readable: true,
    writable: true,
    min: 100,
    max: 25600,
    step: 50,
    values: null,
    on: null,
    off: null,
    ...overrides,
  };
}

function makeEnumOptions(count: number): EnumOptionView[] {
  return Array.from({ length: count }, (_, idx) => ({
    value: idx + 1,
    label: `Option ${idx + 1}`,
  }));
}

test("controlFor selects slider+number for writable range", () => {
  expect(controlFor(makeCap({ kind: "range", writable: true }))).toBe("range");
});

test("controlFor selects segmented for enum with <= 6 values and select for > 6", () => {
  const fourOptions = makeCap({
    id: "polling_rate",
    kind: "enum",
    values: makeEnumOptions(4),
  });
  expect(controlFor(fourOptions)).toBe("segmented");

  const sixOptions = makeCap({
    id: "profile_slot",
    kind: "enum",
    values: makeEnumOptions(6),
  });
  expect(controlFor(sixOptions)).toBe("segmented");

  const sevenOptions = makeCap({
    id: "lighting_preset",
    kind: "enum",
    values: makeEnumOptions(7),
  });
  expect(controlFor(sevenOptions)).toBe("select");
});

test("controlFor selects switch for writable toggle", () => {
  const toggle = makeCap({
    id: "game_mode",
    kind: "toggle",
    on: 1,
    off: 0,
  });
  expect(controlFor(toggle)).toBe("switch");
});

test("controlFor selects read-only text when capability is not writable", () => {
  expect(controlFor(makeCap({ kind: "range", writable: false }))).toBe("text");
  const readOnlyEnum = makeCap({
    kind: "enum",
    writable: false,
    values: makeEnumOptions(2),
  });
  expect(controlFor(readOnlyEnum)).toBe("text");
  expect(controlFor(makeCap({ kind: "toggle", writable: false }))).toBe("text");
});

test("snapToStep clamps to bounds and snaps to valid step multiples", () => {
  expect(snapToStep(800, 100, 25600, 50)).toBe(800);
  expect(snapToStep(824, 100, 25600, 50)).toBe(800);
  expect(snapToStep(825, 100, 25600, 50)).toBe(850);
  expect(snapToStep(50, 100, 25600, 50)).toBe(100);
  expect(snapToStep(30000, 100, 25600, 50)).toBe(25600);
});

test("snapToStep stays on step grid when max - min is not divisible by step", () => {
  expect(snapToStep(10, 0, 10, 3)).toBe(9);
  expect(snapToStep(8, 0, 10, 3)).toBe(9);
  expect(snapToStep(7, 0, 10, 3)).toBe(6);
  expect(snapToStep(Number.NaN, 100, 800, 50)).toBe(100);
  expect(snapToStep(123.6, 100, 200, 0)).toBe(124);
});

test("formatCapabilityLabel uses explicit label or derives readable label from id", () => {
  expect(formatCapabilityLabel("polling_rate")).toBe("Polling rate");
  expect(formatCapabilityLabel("dpi")).toBe("DPI");
  expect(formatCapabilityLabel("rgb_brightness")).toBe("RGB brightness");
  expect(formatCapabilityLabel("lift-off-distance")).toBe("Lift off distance");
  expect(formatCapabilityLabel("polling_rate", "Report rate")).toBe("Report rate");
  expect(formatCapabilityLabel("polling_rate", "   ")).toBe("Polling rate");
});

test("formatEnumOptionLabel prefers explicit label and appends unit when present", () => {
  expect(formatEnumOptionLabel({ value: 1000 }, "Hz")).toBe("1000 Hz");
  expect(formatEnumOptionLabel({ value: 1000, label: "1 kHz" }, "Hz")).toBe("1 kHz");
  expect(formatEnumOptionLabel({ value: 2 }, null)).toBe("2");
});

test("formatCapabilityValue formats unknown, range, enum, and toggle values", () => {
  const dpi = makeCap();
  expect(formatCapabilityValue(dpi, null)).toBe("—");
  expect(formatCapabilityValue(dpi, 1600)).toBe("1600 DPI");

  const rate = makeCap({
    id: "polling_rate",
    kind: "enum",
    unit: "Hz",
    values: [
      { value: 1000, label: "1000 Hz" },
      { value: 500, label: "500 Hz" },
    ],
  });
  expect(formatCapabilityValue(rate, 500)).toBe("500 Hz");
  expect(formatCapabilityValue(rate, null)).toBe("—");

  const toggle = makeCap({ id: "game_mode", kind: "toggle", unit: null, on: 1, off: 0 });
  expect(formatCapabilityValue(toggle, 1)).toBe("On");
  expect(formatCapabilityValue(toggle, 0)).toBe("Off");
  expect(formatCapabilityValue(toggle, null)).toBe("—");
});

test("formatProvenance and formatVidPid match design conventions", () => {
  expect(formatProvenance("device")).toBe("read from device");
  expect(formatProvenance("session")).toBe("set by Switchboard");
  expect(formatProvenance("unknown")).toBe("device does not report this");
  expect(formatVidPid(0x046d, 0xc547)).toBe("0x046D:0xC547");
});
