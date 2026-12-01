"use strict";
/* eslint-disable no-unused-vars -- the handlers are called by cdb through @$scriptContents */
// Switchboard app capture: breakpoint handlers for cdb's JavaScript provider (JsProvider).
// Loaded by tools/capture/app-capture.ps1, which sets the breakpoints and calls configure().
//
// A call is kept only when its handle is open on one of the target HID collections that the
// wrapper passes in (vendor-defined collections of the target devices). Handles open before the
// attach come from the wrapper; later ones are added when CreateFileW opens a target interface
// path and removed at CloseHandle. Every other call is dropped without printing anything about
// it; only per-function hit counts are kept. Kept lines are printed as "SBCAP " + JSON.
// ReadFile is never hooked, so input reports (keystrokes included) are never read.

let arch = "x64";
let collections = []; // [{ pdo: "000000c6", token: "hid#vid_046d&pid_c547&mi_02&col01#", label }]
const handleDev = new Map(); // handle value (number) -> collection label
const pending = new Map(); // thread id -> stack of calls waiting for their return
const counts = {};
const inHid = new Map(); // thread id -> depth of target HidD_* calls in progress

const HID_SET_IOCTL = { 0xb0191: "IOCTL_HID_SET_FEATURE", 0xb0195: "IOCTL_HID_SET_OUTPUT_REPORT" };
const HID_GET_IOCTL = { 0xb0192: "IOCTL_HID_GET_FEATURE", 0xb01a2: "IOCTL_HID_GET_INPUT_REPORT" };
const MAX_REPORT = 4096;

function emit(obj) {
  host.diagnostics.debugLog("SBCAP " + JSON.stringify(obj) + "\n");
}

function bump(key) {
  counts[key] = (counts[key] || 0) + 1;
}

function ctl() {
  return host.namespace.Debugger.Utility.Control;
}

// 64-bit values arrive as numbers when they fit in 53 bits, otherwise as host Int64 objects.
function num(v) {
  if (typeof v === "number") return v;
  try {
    return v.asNumber();
  } catch (e) {
    return NaN;
  }
}

function low32(v) {
  return typeof v === "number" ? v >>> 0 : v.bitwiseAnd(0xffffffff).asNumber() >>> 0;
}

function hexAddr(v) {
  const s = v.toString(16);
  return s.indexOf("0x") === 0 ? s.slice(2) : s;
}

function regs() {
  return host.currentThread.Registers.User;
}

function readPtr(addr) {
  return host.memory.readMemoryValues(addr, 1, arch === "x86" ? 4 : 8)[0];
}

function offset(base, n) {
  return typeof base === "number" ? base + n : base.add(n);
}

// Argument i of the function at its first instruction (Windows x64 or x86 stdcall).
function arg(i) {
  const r = regs();
  if (arch === "x86") return readPtr(offset(r.esp, 4 * (i + 1)));
  switch (i) {
    case 0:
      return r.rcx;
    case 1:
      return r.rdx;
    case 2:
      return r.r8;
    case 3:
      return r.r9;
    default:
      return readPtr(offset(r.rsp, 8 * (i + 1)));
  }
}

function returnAddress() {
  const r = regs();
  return readPtr(arch === "x86" ? r.esp : r.rsp);
}

function returnValue() {
  const r = regs();
  return arch === "x86" ? r.eax : r.rax;
}

function bytesHex(addr, len) {
  const n = Math.min(num(len), MAX_REPORT);
  if (!(n > 0) || !(num(addr) > 0)) return "";
  const values = host.memory.readMemoryValues(addr, n, 1);
  let out = "";
  for (let i = 0; i < n; i++) {
    const b = values[i];
    out += (b < 16 ? "0" : "") + b.toString(16);
  }
  return out;
}

// A real handle value as a number, or NaN for null, pseudo and invalid handles.
function handleValue(v) {
  const h = num(v);
  return h > 0 && h <= 0x7fffffff ? h : NaN;
}

// The target label for a handle, or null.
function deviceOf(handle) {
  const h = handleValue(handle);
  return h === h ? handleDev.get(h) || null : null;
}

// CreateFileW(path, ...): when the path is a target interface, learn the handle at return.
// The path is compared here and never printed.
function onCreateFileW() {
  try {
    bump("CreateFileW.hit");
    const p = num(arg(0));
    if (!(p > 0)) return;
    // With a length, readWideString reads exactly that many characters, which fails when a short
    // path ends near unreadable memory; the retry reads up to the terminating null instead.
    let raw;
    try {
      raw = host.memory.readWideString(arg(0), 260);
    } catch (err) {
      bump("CreateFileW.reread");
      raw = host.memory.readWideString(arg(0));
    }
    const path = String(raw).toLowerCase();
    if (path.indexOf("\\\\?\\hid#") !== 0 && path.indexOf("\\\\.\\hid#") !== 0) return;
    for (const c of collections) {
      if (path.indexOf(c.token) === 4) {
        bump("CreateFileW.target");
        armReturn({ kind: "open", dev: c.label });
        return;
      }
    }
  } catch (err) {
    bump("CreateFileW.error");
  }
}

function onCloseHandle() {
  try {
    const h = handleValue(arg(0));
    if (h === h && handleDev.delete(h)) bump("CloseHandle.target");
  } catch (err) {
    bump("CloseHandle.error");
  }
}

function threadKey() {
  return String(host.currentThread.Id);
}

// While a target HidD_* call runs on a thread, the DeviceIoControl it makes is the same report
// and is not logged twice. (A return-address check misses it: in 32-bit processes the call
// reaches KERNELBASE through a kernel32 stub.)
function enterHid() {
  const t = threadKey();
  inHid.set(t, (inHid.get(t) || 0) + 1);
}

function leaveHid() {
  const t = threadKey();
  const depth = (inHid.get(t) || 1) - 1;
  if (depth > 0) inHid.set(t, depth);
  else inHid.delete(t);
}

// Runs onReturn() when the current function returns, on this thread only.
function armReturn(entry) {
  const tid = threadKey();
  if (!pending.has(tid)) pending.set(tid, []);
  pending.get(tid).push(entry);
  ctl().ExecuteCommand(
    "~. bp /1 0x" + hexAddr(returnAddress()) + ' "dx -r0 @$scriptContents.onReturn();gc"',
  );
}

function onReturn() {
  try {
    const stack = pending.get(threadKey());
    if (!stack || stack.length === 0) return;
    const e = stack.pop();
    if (e.hid) leaveHid();
    if (e.kind === "open") {
      const h = handleValue(returnValue()); // INVALID_HANDLE_VALUE (-1) is not a handle
      if (h === h) handleDev.set(h, e.dev);
      return;
    }
    if (e.kind === "exit") return;
    const rv = low32(returnValue());
    const ok = e.bool8 ? (rv & 0xff) !== 0 : rv !== 0;
    let len = e.len;
    if (e.lenPtr !== null && num(e.lenPtr) > 0)
      len = host.memory.readMemoryValues(e.lenPtr, 1, 4)[0];
    emit({
      kind: "call",
      t: Date.now(),
      fn: e.fn,
      dev: e.dev,
      dir: "in",
      ok: ok,
      hex: ok ? bytesHex(e.buf, len) : "",
    });
  } catch (err) {
    bump("return.error");
  }
}

// (handle, buffer, length) calls that send a report.
function logSend(fn, viaHid) {
  try {
    bump(fn + ".hit");
    const dev = deviceOf(arg(0));
    if (dev === null) return;
    bump(fn + ".target");
    emit({
      kind: "call",
      t: Date.now(),
      fn: fn,
      dev: dev,
      dir: "out",
      hex: bytesHex(arg(1), arg(2)),
    });
    if (viaHid) {
      enterHid();
      armReturn({ kind: "exit", hid: true });
    }
  } catch (err) {
    bump(fn + ".error");
  }
}

// (handle, buffer, length) calls that read a feature or input report (BOOLEAN result).
function logGet(fn) {
  try {
    bump(fn + ".hit");
    const dev = deviceOf(arg(0));
    if (dev === null) return;
    bump(fn + ".target");
    enterHid();
    armReturn({ fn: fn, dev: dev, buf: arg(1), len: arg(2), lenPtr: null, bool8: true, hid: true });
  } catch (err) {
    bump(fn + ".error");
  }
}

function onHidD_SetFeature() {
  logSend("HidD_SetFeature", true);
}
function onHidD_SetOutputReport() {
  logSend("HidD_SetOutputReport", true);
}
function onWriteFile() {
  logSend("WriteFile", false);
}
function onHidD_GetFeature() {
  logGet("HidD_GetFeature");
}
function onHidD_GetInputReport() {
  logGet("HidD_GetInputReport");
}

// DeviceIoControl(handle, code, in, inLen, out, outLen, bytesReturned, overlapped): only the
// four HID report ioctls, and not inside a target HidD_* call (already logged there).
function onDeviceIoControl() {
  try {
    bump("DeviceIoControl.hit");
    const code = low32(arg(1));
    const setName = HID_SET_IOCTL[code];
    const getName = HID_GET_IOCTL[code];
    if (!setName && !getName) return;
    if (inHid.has(threadKey())) return;
    const dev = deviceOf(arg(0));
    if (dev === null) return;
    bump("DeviceIoControl.target");
    if (setName) {
      const useIn = num(arg(2)) > 0 && num(arg(3)) > 0;
      const hex = useIn ? bytesHex(arg(2), arg(3)) : bytesHex(arg(4), arg(5));
      emit({ kind: "call", t: Date.now(), fn: setName, dev: dev, dir: "out", hex: hex });
    } else {
      armReturn({ fn: getName, dev: dev, buf: arg(4), len: arg(5), lenPtr: arg(6), bool8: false });
    }
  } catch (err) {
    bump("DeviceIoControl.error");
  }
}

// WinUSB cannot reach the targets (their interfaces are bound to HidUsb), so it is counted only.
function onWinUsb_WritePipe() {
  bump("WinUsb_WritePipe.hit");
}
function onWinUsb_ControlTransfer() {
  bump("WinUsb_ControlTransfer.hit");
}

// spec: "<pdo>><interface token>><label>|..." (pdo = the 8 hex digits of the \Device\ name);
// open: "<handle hex>=<pdo>|..." for the target's handles already open at attach.
function configure(archName, spec, open) {
  arch = archName === "x86" ? "x86" : "x64";
  collections = [];
  for (const entry of String(spec).split("|")) {
    const f = entry.split(">");
    if (f.length === 3 && /^[0-9a-f]{8}$/.test(f[0]) && /^hid#[0-9a-z_&]+#$/.test(f[1])) {
      collections.push({ pdo: f[0], token: f[1], label: f[2] });
    }
  }
  handleDev.clear();
  for (const pair of String(open).split("|")) {
    const f = pair.split("=");
    const c = collections.filter((x) => x.pdo === f[1])[0];
    const h = parseInt(f[0], 16);
    if (f.length === 2 && c && h > 0) handleDev.set(h, c.label);
  }
}

function ready() {
  let total = 0;
  let unresolved = 0;
  for (const line of ctl().ExecuteCommand("bl")) {
    const m = /^\s*\d+\s+(\S+)\s/.exec(String(line));
    if (m) {
      total++;
      if (m[1].indexOf("u") >= 0) unresolved++;
    }
  }
  emit({
    kind: "ready",
    t: Date.now(),
    arch: arch,
    targets: collections.length,
    open_handles: handleDev.size,
    breakpoints: total,
    unresolved: unresolved,
  });
}

function summary() {
  emit({ kind: "summary", t: Date.now(), counts: counts });
}
