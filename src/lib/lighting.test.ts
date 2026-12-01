import { expect, test } from "bun:test";
import {
  detectUniformColor,
  formatLedCount,
  formatLightingHeaderMeta,
  formatLightingRailMeta,
  formatRgbHex,
  normalizeRgbHex,
  parseRgbHex,
  rgbEquals,
  summarizeControllerColor,
} from "./lighting";
import type { LightingControllerView } from "./types";

function makeController(overrides: Partial<LightingControllerView> = {}): LightingControllerView {
  return {
    index: 0,
    name: "Demo Keyboard",
    vendor: "Acme",
    deviceType: "Keyboard",
    ledCount: 2,
    zones: [{ name: "Keys", zoneType: "Matrix", ledCount: 2 }],
    colors: [
      { r: 0x2f, g: 0x6f, b: 0xdf },
      { r: 0x2f, g: 0x6f, b: 0xdf },
    ],
    ...overrides,
  };
}

test("parseRgbHex parses 6-digit hex strings with or without leading #", () => {
  expect(parseRgbHex("#2f6fdf")).toEqual({ r: 0x2f, g: 0x6f, b: 0xdf });
  expect(parseRgbHex("FF0088")).toEqual({ r: 0xff, g: 0x00, b: 0x88 });
  expect(parseRgbHex("  #0a0b0c  ")).toEqual({ r: 0x0a, g: 0x0b, b: 0x0c });

  expect(parseRgbHex("")).toBeNull();
  expect(parseRgbHex("#fff")).toBeNull();
  expect(parseRgbHex("#1234567")).toBeNull();
  expect(parseRgbHex("GGGGGG")).toBeNull();
  expect(parseRgbHex("##112233")).toBeNull();
});

test("formatRgbHex and normalizeRgbHex produce uppercase #RRGGBB strings", () => {
  expect(formatRgbHex({ r: 0, g: 0, b: 0 })).toBe("#000000");
  expect(formatRgbHex({ r: 0x0a, g: 0xbc, b: 0x05 })).toBe("#0ABC05");
  expect(formatRgbHex({ r: 300, g: -5, b: 127.6 })).toBe("#FF0080");

  expect(normalizeRgbHex("2f6fdf")).toBe("#2F6FDF");
  expect(normalizeRgbHex(" #00ffaa ")).toBe("#00FFAA");
  expect(normalizeRgbHex("bad")).toBeNull();
});

test("rgbEquals and detectUniformColor detect agreement, disagreement, and empty lists", () => {
  const blue = { r: 0x2f, g: 0x6f, b: 0xdf };
  const red = { r: 0xff, g: 0x00, b: 0x00 };

  expect(rgbEquals(blue, { r: 0x2f, g: 0x6f, b: 0xdf })).toBe(true);
  expect(rgbEquals(blue, red)).toBe(false);

  expect(detectUniformColor([])).toBeNull();
  expect(detectUniformColor([blue])).toEqual(blue);
  expect(detectUniformColor([blue, { r: 0x2f, g: 0x6f, b: 0xdf }])).toEqual(blue);
  expect(detectUniformColor([blue, red])).toBeNull();
});

test("summarizeControllerColor distinguishes empty, uniform, and mixed LED states", () => {
  expect(summarizeControllerColor([])).toEqual({ kind: "empty" });
  expect(
    summarizeControllerColor([
      { r: 0x10, g: 0x20, b: 0x30 },
      { r: 0x10, g: 0x20, b: 0x30 },
    ]),
  ).toEqual({
    kind: "uniform",
    color: { r: 0x10, g: 0x20, b: 0x30 },
    hex: "#102030",
  });
  expect(
    summarizeControllerColor([
      { r: 0x10, g: 0x20, b: 0x30 },
      { r: 0x10, g: 0x20, b: 0x31 },
    ]),
  ).toEqual({ kind: "mixed" });
});

test("formatLedCount and rail/header metadata format vendor, type, LEDs, and zones", () => {
  expect(formatLedCount(1)).toBe("1 LED");
  expect(formatLedCount(0)).toBe("0 LEDs");
  expect(formatLedCount(104)).toBe("104 LEDs");

  const board = makeController();
  expect(formatLightingRailMeta(board)).toBe("Keyboard · 2 LEDs");
  expect(formatLightingHeaderMeta(board)).toBe("Acme · Keyboard · 2 LEDs · 1 zone");

  const noVendor = makeController({
    vendor: "",
    deviceType: "LED Strip",
    ledCount: 1,
    zones: [],
  });
  expect(formatLightingRailMeta(noVendor)).toBe("LED Strip · 1 LED");
  expect(formatLightingHeaderMeta(noVendor)).toBe("LED Strip · 1 LED");
});
