# App capture: a vendor app's own HID report calls

Records the HID reports that one vendor app (Logitech G HUB's `lghub_agent.exe`, the GK330
Keyboard app's `OemDrv.exe`) sends to one of our target devices, so a module can be written from
real bytes. USB bus tracing with built-in ETW logs no payloads on Windows (ADR-009), so this
records the calls inside the app instead.

## What it uses

| Part | What it is |
|---|---|
| `cdb.exe` | Microsoft's console debugger from the installed WinDbg app (Microsoft-signed), x64 or x86 to match the target |
| `app-capture.ps1` | Wrapper, run as the normal user. Checks the target, attaches, reads cdb's output, detaches, parses, scans, deletes |
| `app-capture.js` | Breakpoint handlers that run inside cdb (its JavaScript provider) |
| `app-capture-lib.ps1` | Parser and canary scanner (pure functions over text) |
| `test-app-capture.ps1` | Tests for the parser and the scanner, on synthetic files; run in CI |

Nothing is installed, downloaded or injected, and no driver is loaded. The wrapper accepts only
the approved targets (`lghub_agent`, `OemDrv`, and our own `sbprobe` for dry runs) and refuses
one that runs as another user or above medium integrity, so there is no UAC prompt.

## What it records

Only calls on the **vendor-defined HID collections** (usage page 0xFF00 and above) of the
target devices (default `046d:c547` and `3554:fa09`). Keyboard, mouse and consumer-control
collections never match, and neither does G HUB's virtual keyboard (`046d:c232`).

- Sent reports: `HidD_SetFeature`, `HidD_SetOutputReport`, `WriteFile`, and the HID set-report
  IOCTLs through `DeviceIoControl` when not already logged by a `HidD_*` call.
- Reports the device returns to a request: `HidD_GetFeature`, `HidD_GetInputReport` and the
  matching IOCTLs, logged at return with `ok`.
- WinUSB calls are counted only: the target interfaces are bound to HidUsb, not WinUSB.

Handles open before the attach are found from outside the app (handle duplication plus a
name query, compared in memory). Handles opened later are learned at `CreateFileW` and dropped
at `CloseHandle`. Each kept call is one line: time, function, collection label
(`046d:c547 mi_02 col02 up_ff00:0002`, no serial or path), direction and bytes.

## What it cannot see

- **Typing or any other input.** `ReadFile` is never hooked, so input reports are never read,
  and keyboard collections never match.
- Anything outside the attached process, or writes the app makes through a service or driver:
  if a setting changes and no call is logged, the app writes from elsewhere.

## Output and deletion

Raw output lives in `.evidence/app-capture/<run>/` (gitignored) only while the wrapper runs.
At the end it always:

1. detaches with `qd` after a break-in (never a kill: a killed debugger would leave breakpoints in
   the app). It breaks in only while a debugger is attached to the target: without one, the
   break-in would crash the app. If cdb does not exit, it says so, leaves it attached and
   exits 3;
2. parses the raw lines to `.evidence/captures/<run>.app-capture.json` (format
   `switchboard-app-capture/0`: calls on target collections plus `module watch` labels);
3. scans every raw file and the parsed file for the canary phrase (text, ASCII and UTF-16 bytes,
   keyboard usage ids, and keyboard reports replayed as key presses) and prints `canary hits=<n>`.
   Any hit deletes the parsed file too and exits 2;
4. deletes the run folder and prints `raw deleted` (or `raw NOT deleted`, exit 2).

## Running it

```powershell
pwsh -File tools/capture/app-capture.ps1 -Process OemDrv -WaitSeconds 600 -Label gk330-lighting `
  -MaxSeconds 900 -StopFile $env:TEMP\gk330.stop
pwsh -File tools/capture/app-capture.ps1 -Process lghub_agent -Label ghub-dpi-rate -MaxSeconds 900 `
  -StopFile $env:TEMP\ghub.stop -WatchModule modules/logitech/lightspeed-hidpp-mouse.json -WatchCaps dpi,polling_rate
```

Stop a run by creating its stop file, never with Ctrl+C or by closing the window: those skip
the detach. `-WaitSeconds` waits for an app that is not open yet and attaches once it starts.
`-WatchModule` records the watched capabilities' values next to the calls, so each write lines up
with a setting change; `-StopWhenRestored` also ends the run 3 s after every watched capability
has changed and is back at its initial value. `-Diagnostic` keeps cdb's own output until the end
of the run and prints flagged lines: use it only on our own processes.
