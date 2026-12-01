import { expect, test } from "bun:test";
import {
  consensusPercent,
  formatAllMonitorsCount,
  formatAllMonitorsWriteSummary,
  formatInputSwitchPrompt,
  formatMonitorCode,
  formatMonitorHeaderMeta,
  formatMonitorRailMeta,
  formatResidentStatusText,
  valueToPercent,
} from "./monitors";
import type { MonitorView } from "./types";

function makeMonitor(overrides: Partial<MonitorView> = {}): MonitorView {
  return {
    id: "GSM778B-5&1234abcd&0&UID4352",
    name: "LG ULTRAGEAR",
    manufacturer: "GSM",
    productCode: 0x778b,
    primary: true,
    ddc: true,
    ...overrides,
  };
}

test("formatMonitorCode and rail/header metadata include manufacturer, code, and DDC note", () => {
  expect(formatMonitorCode("gsm", 0x778b)).toBe("GSM 0x778B");
  expect(formatMonitorCode("", 0x40bb)).toBe("0x40BB");

  const ddcMonitor = makeMonitor();
  expect(formatMonitorRailMeta(ddcMonitor)).toBe("GSM 0x778B");
  expect(formatMonitorHeaderMeta(ddcMonitor)).toBe(
    "GSM 0x778B · GSM778B-5&1234abcd&0&UID4352 · primary",
  );

  const noDdc = makeMonitor({
    id: "DEL40BB-2",
    name: "DELL S2715H",
    manufacturer: "DEL",
    productCode: 0x40bb,
    primary: false,
    ddc: false,
  });
  expect(formatMonitorRailMeta(noDdc)).toBe("DEL 0x40BB · no DDC/CI");
  expect(formatMonitorHeaderMeta(noDdc)).toBe("DEL 0x40BB · DEL40BB-2 · no DDC/CI");
});

test("formatAllMonitorsCount summarizes total and DDC/CI display counts", () => {
  expect(formatAllMonitorsCount([])).toBe("No displays");
  expect(formatAllMonitorsCount([makeMonitor()])).toBe("1 display");
  expect(formatAllMonitorsCount([makeMonitor(), makeMonitor({ id: "DEL40BB-2" })])).toBe(
    "2 displays",
  );
  expect(
    formatAllMonitorsCount([makeMonitor(), makeMonitor({ id: "DEL40BB-2", ddc: false })]),
  ).toBe("2 displays (1 DDC/CI)");
});

test("formatInputSwitchPrompt matches the inline warning copy", () => {
  expect(formatInputSwitchPrompt("LG ULTRAGEAR", "HDMI-1")).toBe(
    "Switch LG ULTRAGEAR to HDMI-1? This screen goes dark if nothing is connected there.",
  );
});

test("formatResidentStatusText handles loading, missing, running, and stopped states", () => {
  expect(formatResidentStatusText(null, true)).toBe("Checking status…");
  expect(formatResidentStatusText(null, false)).toBe("Status unavailable");
  expect(
    formatResidentStatusText({ installed: false, running: false, autostart: false }, false),
  ).toBe("Not installed with this build");
  expect(
    formatResidentStatusText({ installed: true, running: true, autostart: false }, false),
  ).toBe("Running");
  expect(
    formatResidentStatusText({ installed: true, running: false, autostart: true }, false),
  ).toBe("Not running");
});

test("valueToPercent and consensusPercent handle scaling, bounds, and disagreement", () => {
  expect(valueToPercent(null)).toBeNull();
  expect(valueToPercent({ current: 50, max: 0 })).toBeNull();
  expect(valueToPercent({ current: 50, max: 100 })).toBe(50);
  expect(valueToPercent({ current: 128, max: 255 })).toBe(50);
  expect(valueToPercent({ current: 150, max: 100 })).toBe(100);

  expect(consensusPercent([null, null])).toBeNull();
  expect(
    consensusPercent([
      { current: 50, max: 100 },
      { current: 128, max: 255 },
    ]),
  ).toBe(50);
  expect(
    consensusPercent([
      { current: 40, max: 100 },
      { current: 80, max: 100 },
    ]),
  ).toBeNull();
  // A monitor that could not be read is not evidence that it agrees.
  expect(consensusPercent([{ current: 75, max: 100 }, null])).toBeNull();
  expect(consensusPercent([{ current: 75, max: 100 }])).toBe(75);
});

test("formatAllMonitorsWriteSummary counts updated monitors", () => {
  expect(formatAllMonitorsWriteSummary({ results: [], skipped: [] })).toBe("no monitors updated");
  const oneUpdated = {
    results: [{ id: "1", name: "LG", current: 60, max: 100 }],
    skipped: [],
  };
  expect(formatAllMonitorsWriteSummary(oneUpdated)).toBe("set by Switchboard (1 monitor)");
  const twoUpdated = {
    results: [
      { id: "1", name: "LG", current: 60, max: 100 },
      { id: "2", name: "Dell", current: 60, max: 100 },
    ],
    skipped: [],
  };
  expect(formatAllMonitorsWriteSummary(twoUpdated)).toBe("set by Switchboard (2 monitors)");
});
