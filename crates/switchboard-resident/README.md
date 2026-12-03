# `switchboard-resident`

Opt-in Windows tray resident for Switchboard global monitor brightness hotkeys.
The resident runs a single-instance Win32 message-only window (`HWND_MESSAGE`) on a
plain `GetMessageW` loop with direct Win32 FFI (`user32`, `shell32`, `kernel32`, `ole32`),
no timers, no polling, no background threads, and no heap allocations while idle.

## Footprint budget (plan P2.3)

- **Target (ARCHITECTURE.md):** single-digit MB RAM, zero background CPU.
- **Hard gate (plan P2.3):** **fails the phase if Working Set > 25 MB RAM or any measurable
  idle CPU** over a 60-second idle window.
- **Dependencies:** `switchboard-core`, `serde`, and `serde_json` only.

## How to measure (Windows PowerShell)

Build the release binary, start the resident, wait briefly for tray registration to settle,
then sample `WorkingSet64` and `CPU` across 60 idle seconds with `Get-Process`:

```powershell
cargo build --release -p switchboard-resident
$proc = Start-Process -FilePath ".\target\release\switchboard-resident.exe" -PassThru
Start-Sleep -Seconds 2

$before = Get-Process -Id $proc.Id
Start-Sleep -Seconds 60
$after = Get-Process -Id $proc.Id

$wsMb = [math]::Round($after.WorkingSet64 / 1MB, 2)
$cpuDelta = [math]::Round($after.CPU - $before.CPU, 4)
Write-Host "WorkingSet: $wsMb MB | Idle CPU delta (60s): $cpuDelta s"
```

Pass criteria:
- `$wsMb` <= 25 MB (target < 10 MB)
- `$cpuDelta` == 0 s over the 60-second idle window

## Smoke testing without a tray (`--once`)

```powershell
.\target\release\switchboard-resident.exe --once 10
.\target\release\switchboard-resident.exe --once -10
```

## Optional config

Read-only at `%APPDATA%\Switchboard\resident.json` (never created automatically):

```json
{
  "hotkeys": [
    { "keys": "Ctrl+Alt+Up", "action": "brightness", "delta": 10 },
    { "keys": "Ctrl+Alt+Down", "action": "brightness", "delta": -10 },
    { "keys": "Ctrl+Alt+Shift+Up", "action": "brightness", "delta": 2 },
    { "keys": "Ctrl+Alt+Shift+Down", "action": "brightness", "delta": -2 }
  ]
}
```
