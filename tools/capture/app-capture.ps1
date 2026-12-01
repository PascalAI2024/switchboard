# Switchboard app capture: record one vendor app's own HID report calls with Microsoft's cdb.
#
# Runs as the normal user: no install, no download, no driver, no elevation, no window. The
# debugger comes from the installed WinDbg app (Microsoft-signed). It attaches to ONE process,
# logs report bytes only for calls on the vendor-defined HID collections of -Devices, detaches
# with `qd` (never a kill), then this script parses the result, scans every raw file for the
# canary phrase, deletes the raw files and prints the checks. See tools/capture/README.md.
[CmdletBinding()]
param(
    # Process name or PID; only lghub_agent, OemDrv and sbprobe are accepted. Exactly one
    # process must match.
    [Parameter(Mandatory)] [string]$Process,
    # Optional, with a name: wait up to this long for the process to start (polled every 500 ms,
    # nothing attached before it exists). Exit 4 if it does not start or the stop file appears.
    [ValidateRange(0, 900)] [int]$WaitSeconds = 0,
    [Parameter(Mandatory)] [ValidatePattern('^[a-z0-9-]+$')] [string]$Label,
    [string[]]$Devices = @('046d:c547', '3554:fa09'),
    [ValidateRange(5, 1800)] [int]$MaxSeconds = 300,
    # Optional: the run ends when this file exists.
    [string]$StopFile = '',
    # Optional ground-truth labels: sbprobe module watch on these capabilities.
    [string]$WatchModule = '',
    [string[]]$WatchCaps = @(),
    # With -WatchModule: also end the run 3 s after every watched capability has changed and is
    # back at its initial value.
    [switch]$StopWhenRestored,
    # Phrase searched for in every raw file before deletion. Any hit fails the run.
    [string]$Canary = 'zebra quartz 4791',
    # Keep cdb's own output (after attach) in cdb.log until the end of the run, for debugging.
    [switch]$Diagnostic
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'app-capture-lib.ps1')

$repo = Split-Path (Split-Path $PSScriptRoot)
$stamp = (Get-Date).ToString('yyyyMMdd-HHmmss')
$runDir = Join-Path $repo ".evidence\app-capture\$stamp-$Label"
$capDir = Join-Path $repo '.evidence\captures'
$outFile = Join-Path $capDir "$stamp-$Label.app-capture.json"
$rawPath = Join-Path $runDir 'raw.jsonl'
$logPath = Join-Path $runDir 'cdb.log'
$labelPath = Join-Path $runDir 'labels.jsonl'
$cmdPath = Join-Path $runDir 'cdb-commands.txt'
$noSymDir = Join-Path $runDir 'nosym'
$Devices = @($Devices | ForEach-Object { $_ -split ',' } | Where-Object { $_ } | ForEach-Object { $_.Trim().ToLowerInvariant() })
# pwsh -File passes "dpi,polling_rate" as one string.
$WatchCaps = @($WatchCaps | ForEach-Object { $_ -split ',' } | Where-Object { $_ } | ForEach-Object { $_.Trim() })

Add-Type -Namespace Switchboard -Name AppCaptureNative -MemberDefinition @'
[DllImport("kernel32.dll", SetLastError=true)] static extern IntPtr OpenProcess(uint access, bool inherit, int pid);
[DllImport("kernel32.dll", SetLastError=true)] static extern bool CloseHandle(IntPtr h);
[DllImport("kernel32.dll", SetLastError=true)] static extern bool DebugBreakProcess(IntPtr h);
[DllImport("kernel32.dll", SetLastError=true)] static extern bool IsWow64Process(IntPtr h, out bool wow64);
[DllImport("advapi32.dll", SetLastError=true)] static extern bool OpenProcessToken(IntPtr h, uint access, out IntPtr token);
[DllImport("advapi32.dll", SetLastError=true)] static extern bool GetTokenInformation(IntPtr t, int cls, IntPtr buf, int len, out int ret);
[DllImport("advapi32.dll")] static extern IntPtr GetSidSubAuthority(IntPtr sid, uint n);
[DllImport("advapi32.dll")] static extern IntPtr GetSidSubAuthorityCount(IntPtr sid);
public static string Integrity(int pid) {
    IntPtr p = OpenProcess(0x1000, false, pid); if (p == IntPtr.Zero) return "unknown";
    try {
        IntPtr t; if (!OpenProcessToken(p, 0x8, out t)) return "unknown";
        try {
            int len; GetTokenInformation(t, 25, IntPtr.Zero, 0, out len);
            IntPtr b = Marshal.AllocHGlobal(len);
            try {
                if (!GetTokenInformation(t, 25, b, len, out len)) return "unknown";
                IntPtr sid = Marshal.ReadIntPtr(b);
                int n = Marshal.ReadByte(GetSidSubAuthorityCount(sid));
                int v = Marshal.ReadInt32(GetSidSubAuthority(sid, (uint)(n - 1)));
                return v >= 0x4000 ? "system" : v >= 0x3000 ? "high" : v >= 0x2000 ? "medium" : "low";
            } finally { Marshal.FreeHGlobal(b); }
        } finally { CloseHandle(t); }
    } finally { CloseHandle(p); }
}
public static bool IsX86(int pid) {
    IntPtr p = OpenProcess(0x1000, false, pid); if (p == IntPtr.Zero) throw new System.ComponentModel.Win32Exception();
    try { bool w; if (!IsWow64Process(p, out w)) throw new System.ComponentModel.Win32Exception(); return w; }
    finally { CloseHandle(p); }
}
[DllImport("kernel32.dll", SetLastError=true)] static extern bool CheckRemoteDebuggerPresent(IntPtr h, out bool present);
// Breaks into the target only while a debugger is attached to it. Without one, the int3 that
// DebugBreakProcess raises is unhandled and ends the process.
public static bool BreakIn(int pid) {
    IntPtr p = OpenProcess(0x1F0FFF, false, pid); if (p == IntPtr.Zero) return false;
    try {
        bool debugged;
        if (!CheckRemoteDebuggerPresent(p, out debugged) || !debugged) return false;
        return DebugBreakProcess(p);
    } finally { CloseHandle(p); }
}
'@

# Finds the target's existing handles to the target collections, from outside the target: each
# of its handles is duplicated into this process, and only file handles of unknown file type
# (never disk files, pipes or consoles) get a name query, with a 200 ms limit. Names are
# compared in memory and never printed or written.
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Threading.Tasks;
namespace Switchboard {
public static class HandleMap {
    [DllImport("ntdll.dll")] static extern int NtQuerySystemInformation(int cls, IntPtr buf, int len, out int ret);
    [DllImport("ntdll.dll")] static extern int NtQueryObject(IntPtr h, int cls, IntPtr buf, int len, out int ret);
    [DllImport("kernel32.dll", SetLastError=true)] static extern IntPtr OpenProcess(uint access, bool inherit, int pid);
    [DllImport("kernel32.dll", SetLastError=true)] static extern bool DuplicateHandle(IntPtr sp, IntPtr sh, IntPtr tp, out IntPtr th, uint access, bool inherit, uint options);
    [DllImport("kernel32.dll")] static extern IntPtr GetCurrentProcess();
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
    [DllImport("kernel32.dll")] static extern uint GetFileType(IntPtr h);

    static string QueryName(IntPtr h, int cls) {
        const int len = 0x1000;
        IntPtr b = Marshal.AllocHGlobal(len);
        try {
            int ret;
            if (NtQueryObject(h, cls, b, len, out ret) != 0) return null;
            int n = (ushort)Marshal.ReadInt16(b);
            if (n == 0) return "";
            return Marshal.PtrToStringUni(Marshal.ReadIntPtr(b, IntPtr.Size), n / 2);
        } finally { Marshal.FreeHGlobal(b); }
    }

    // Returns "<handle hex>=<pdo>" for each handle of pid whose object is \Device\<pdo> in wantedPdo.
    public static string[] Find(int pid, string[] wantedPdo) {
        var wanted = new HashSet<string>(wantedPdo, StringComparer.OrdinalIgnoreCase);
        var found = new List<string>();
        IntPtr proc = OpenProcess(0x0040, false, pid); // PROCESS_DUP_HANDLE
        if (proc == IntPtr.Zero) throw new System.ComponentModel.Win32Exception();
        IntPtr buf = IntPtr.Zero;
        try {
            int len = 1 << 22, status, ret;
            while (true) {
                buf = Marshal.AllocHGlobal(len);
                status = NtQuerySystemInformation(64, buf, len, out ret); // SystemExtendedHandleInformation
                if (status != unchecked((int)0xC0000004)) break;
                Marshal.FreeHGlobal(buf); buf = IntPtr.Zero;
                len = Math.Max(len * 2, ret + (1 << 16));
            }
            if (status != 0) throw new InvalidOperationException("NtQuerySystemInformation 0x" + status.ToString("x"));
            long count = Marshal.ReadIntPtr(buf).ToInt64();
            int size = IntPtr.Size == 8 ? 40 : 28;
            for (long i = 0; i < count; i++) {
                IntPtr e = new IntPtr(buf.ToInt64() + IntPtr.Size * 2 + i * size);
                if (Marshal.ReadIntPtr(e, IntPtr.Size).ToInt64() != pid) continue;
                IntPtr hv = Marshal.ReadIntPtr(e, IntPtr.Size * 2);
                IntPtr dup;
                if (!DuplicateHandle(proc, hv, GetCurrentProcess(), out dup, 0, false, 2)) continue;
                bool close = true;
                try {
                    if (QueryName(dup, 2) != "File") continue;   // ObjectTypeInformation
                    if (GetFileType(dup) != 0) continue;         // FILE_TYPE_UNKNOWN only
                    IntPtr d = dup;
                    var t = Task.Run(() => QueryName(d, 1));     // ObjectNameInformation
                    if (!t.Wait(200)) { close = false; continue; } // blocked: abandon, never wait
                    string name = t.Result;
                    if (name == null || !name.StartsWith(@"\Device\", StringComparison.OrdinalIgnoreCase)) continue;
                    string pdo = name.Substring(8);
                    if (wanted.Contains(pdo)) found.Add(hv.ToInt64().ToString("x") + "=" + pdo.ToLowerInvariant());
                } finally { if (close) CloseHandle(dup); }
            }
        } finally {
            if (buf != IntPtr.Zero) Marshal.FreeHGlobal(buf);
            CloseHandle(proc);
        }
        return found.ToArray();
    }
}
}
'@

function Get-TargetCollections([string[]]$Wanted) {
    # Vendor-defined (usage page 0xFF00 and above) HID collections of the wanted VID:PIDs.
    # Keyboard, mouse and consumer-control collections never match.
    foreach ($d in Get-PnpDevice -PresentOnly -Class HIDClass) {
        $m = [regex]::Match($d.InstanceId, '^HID\\VID_([0-9A-F]{4})&PID_([0-9A-F]{4})(?:&MI_([0-9A-F]{2}))?(?:&COL([0-9A-F]{2}))?\\')
        if (-not $m.Success) { continue }
        $vp = "$($m.Groups[1].Value):$($m.Groups[2].Value)".ToLowerInvariant()
        if ($Wanted -notcontains $vp) { continue }
        $hw = @((Get-PnpDeviceProperty -InstanceId $d.InstanceId -KeyName DEVPKEY_Device_HardwareIds).Data)
        $up = $hw | ForEach-Object { [regex]::Match($_, 'HID_DEVICE_UP:([0-9A-F]{4})_U:([0-9A-F]{4})') } |
            Where-Object Success | Select-Object -First 1
        if (-not $up -or [Convert]::ToInt32($up.Groups[1].Value, 16) -lt 0xFF00) { continue }
        $pdo = [string](Get-PnpDeviceProperty -InstanceId $d.InstanceId -KeyName DEVPKEY_Device_PDOName).Data
        $pm = [regex]::Match($pdo, '^\\Device\\([0-9A-Fa-f]{8})$')
        if (-not $pm.Success) { continue }
        $mi = if ($m.Groups[3].Success) { " mi_$($m.Groups[3].Value)" } else { '' }
        $col = if ($m.Groups[4].Success) { " col$($m.Groups[4].Value)" } else { '' }
        [pscustomobject]@{
            Pdo   = $pm.Groups[1].Value.ToLowerInvariant()
            # Interface paths look like \\?\hid#vid_046d&pid_c547&mi_02&col02#<instance>#{guid}.
            Token = 'hid#' + ($d.InstanceId -split '\\')[1].ToLowerInvariant() + '#'
            Label = ("$vp$mi$col up_$($up.Groups[1].Value):$($up.Groups[2].Value)").ToLowerInvariant()
        }
    }
}

# --- Target checks: approved app, one process, this user, medium integrity -----------------
$allowed = @('lghub_agent', 'OemDrv', 'sbprobe')
$byPid = $Process -match '^\d+$'
$name = $Process -replace '\.exe$', ''
if (-not $byPid -and $name -notin $allowed) { throw "'$name' is not an approved target ($($allowed -join ', ')). Stopping." }
$procs = @(if ($byPid) { Get-Process -Id ([int]$Process) } else { Get-Process -Name $name -ErrorAction SilentlyContinue })
if (-not $byPid -and $procs.Count -eq 0 -and $WaitSeconds -gt 0) {
    $waited = [Diagnostics.Stopwatch]::StartNew()
    while ($procs.Count -eq 0 -and $waited.Elapsed.TotalSeconds -lt $WaitSeconds) {
        if ($StopFile -and (Test-Path -LiteralPath $StopFile)) { break }
        Start-Sleep -Milliseconds 500
        $procs = @(Get-Process -Name $name -ErrorAction SilentlyContinue)
    }
    if ($procs.Count -eq 0) { Write-Host "NOT STARTED $name did not start within $([int]$waited.Elapsed.TotalSeconds) s; nothing attached"; exit 4 }
    Write-Host "WAITED $name started after $([math]::Round($waited.Elapsed.TotalSeconds, 1)) s"
}
if ($procs.Count -ne 1) { throw "Expected exactly one '$Process' process, found $($procs.Count)." }
$target = $procs[0]
if ($target.ProcessName -notin $allowed) { throw "'$($target.ProcessName)' is not an approved target ($($allowed -join ', ')). Stopping." }
$owner = Invoke-CimMethod -InputObject (Get-CimInstance Win32_Process -Filter "ProcessId=$($target.Id)") -MethodName GetOwner
if ($owner.User -ne $env:USERNAME) { throw "$($target.ProcessName) runs as '$($owner.User)', not '$env:USERNAME'. Stopping." }
$integrity = [Switchboard.AppCaptureNative]::Integrity($target.Id)
if ($integrity -ne 'medium') { throw "$($target.ProcessName) runs at '$integrity' integrity; this tool attaches only at medium. Stopping." }
$arch = if ([Switchboard.AppCaptureNative]::IsX86($target.Id)) { 'x86' } else { 'x64' }
$pkg = (Get-AppxPackage -Name Microsoft.WinDbg | Select-Object -First 1).InstallLocation
if (-not $pkg) { throw 'The WinDbg app (Microsoft.WinDbg) is not installed.' }
$cdb = Join-Path $pkg ($(if ($arch -eq 'x86') { 'x86' } else { 'amd64' }) + '\cdb.exe')
$collections = @(Get-TargetCollections $Devices)
if ($collections.Count -eq 0) { throw "No vendor-defined HID collection present for $($Devices -join ', ')." }
$deviceLabels = @($collections | ForEach-Object Label)
$spec = ($collections | ForEach-Object { "$($_.Pdo)>$($_.Token)>$($_.Label)" }) -join '|'

$openHandles = @([Switchboard.HandleMap]::Find($target.Id, [string[]]@($collections | ForEach-Object Pdo)))

New-Item -ItemType Directory -Force -Path $runDir, $noSymDir, $capDir | Out-Null
$js = Join-Path $PSScriptRoot 'app-capture.js'
$bp = { param($sym, $fn) "bu $sym `"dx -r0 @`$scriptContents.$fn();gc`"" }
@(
    'sxi ld', 'sxi ud'
    ".scriptload `"$js`""
    "dx -r0 @`$scriptContents.configure(`"$arch`", `"$spec`", `"$($openHandles -join '|')`")"
    (& $bp 'KERNELBASE!CreateFileW' 'onCreateFileW')
    (& $bp 'KERNELBASE!CloseHandle' 'onCloseHandle')
    (& $bp 'hid!HidD_SetFeature' 'onHidD_SetFeature')
    (& $bp 'hid!HidD_SetOutputReport' 'onHidD_SetOutputReport')
    (& $bp 'hid!HidD_GetFeature' 'onHidD_GetFeature')
    (& $bp 'hid!HidD_GetInputReport' 'onHidD_GetInputReport')
    (& $bp 'KERNELBASE!WriteFile' 'onWriteFile')
    (& $bp 'KERNELBASE!DeviceIoControl' 'onDeviceIoControl')
    (& $bp 'winusb!WinUsb_WritePipe' 'onWinUsb_WritePipe')
    (& $bp 'winusb!WinUsb_ControlTransfer' 'onWinUsb_ControlTransfer')
    'dx -r0 @$scriptContents.ready()'
    'g'
) | Set-Content -LiteralPath $cmdPath -Encoding ascii

# --- Attach --------------------------------------------------------------------------------
$psi = [Diagnostics.ProcessStartInfo]::new($cdb)
foreach ($a in @('-p', "$($target.Id)", '-pd', '-y', $noSymDir, '-cf', $cmdPath)) { $psi.ArgumentList.Add($a) }
$psi.UseShellExecute = $false
$psi.CreateNoWindow = $true
$psi.RedirectStandardInput = $true
$psi.RedirectStandardOutput = $true
$psi.RedirectStandardError = $true
$null = $psi.Environment.Remove('_NT_SYMBOL_PATH')
$null = $psi.Environment.Remove('_NT_ALT_SYMBOL_PATH')

$raw = [IO.StreamWriter]::new($rawPath, $false, [Text.UTF8Encoding]::new($false))
$log = if ($Diagnostic) { [IO.StreamWriter]::new($logPath, $false, [Text.UTF8Encoding]::new($false)) } else { $null }
$S = @{ Proc = $null; Task = $null; Eof = $true; Ready = $null; Calls = 0 }

function Read-CdbOutput([int]$WaitMs) {
    # Moves cdb output into raw.jsonl (SBCAP lines) and, with -Diagnostic, cdb.log (other lines
    # after attach). Without -Diagnostic, other lines are dropped in memory.
    $deadline = [DateTime]::UtcNow.AddMilliseconds($WaitMs)
    while (-not $S.Eof) {
        $left = [Math]::Max(0, [int]($deadline - [DateTime]::UtcNow).TotalMilliseconds)
        if (-not $S.Task.Wait($left)) { return }
        $line = $S.Task.Result
        if ($null -eq $line) { $S.Eof = $true; return }
        $S.Task = $S.Proc.StandardOutput.ReadLineAsync()
        $i = $line.IndexOf('SBCAP ')
        if ($i -ge 0) {
            $json = $line.Substring($i + 6)
            $raw.WriteLine($json)
            if ($json.StartsWith('{"kind":"call"')) { $S.Calls++ }
            elseif ($json.StartsWith('{"kind":"ready"')) { $S.Ready = $json | ConvertFrom-Json }
        } elseif ($null -ne $S.Ready -and $null -ne $log) {
            $log.WriteLine($line)
        }
    }
}

function Invoke-Detach {
    # Break in, print the counts, clear breakpoints, detach. Never kills cdb or the target.
    for ($attempt = 1; $attempt -le 2 -and -not $S.Proc.HasExited; $attempt++) {
        if (-not $target.HasExited -and -not [Switchboard.AppCaptureNative]::BreakIn($target.Id)) {
            Write-Host "DETACH no break-in (attempt $attempt): no debugger attached to the target"
        }
        try {
            $S.Proc.StandardInput.WriteLine('dx -r0 @$scriptContents.summary()')
            $S.Proc.StandardInput.WriteLine('bc *')
            $S.Proc.StandardInput.WriteLine($(if ($target.HasExited) { 'q' } else { 'qd' }))
            $S.Proc.StandardInput.Flush()
        } catch { }
        $until = [DateTime]::UtcNow.AddSeconds(20)
        while (-not $S.Proc.HasExited -and [DateTime]::UtcNow -lt $until) { Read-CdbOutput 250 }
    }
    Read-CdbOutput 2000
    return $S.Proc.HasExited
}

$startMs = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
$stopMs = $startMs
$watch = $null
$detached = $true
$stopReason = 'error'
$failure = $null
try {
    $S.Proc = [Diagnostics.Process]::Start($psi)
    $S.Task = $S.Proc.StandardOutput.ReadLineAsync()
    $S.Eof = $false
    $null = $S.Proc.StandardError.ReadToEndAsync()
    $until = [DateTime]::UtcNow.AddSeconds(60)
    while ($null -eq $S.Ready -and -not $S.Eof -and [DateTime]::UtcNow -lt $until) { Read-CdbOutput 250 }
    if ($null -eq $S.Ready) { throw 'cdb did not attach and arm its breakpoints within 60 s.' }
    Write-Host ("ATTACHED {0} pid={1} arch={2} targets={3} breakpoints={4} unresolved={5}" -f
        $target.ProcessName, $target.Id, $arch, $S.Ready.targets, $S.Ready.breakpoints, $S.Ready.unresolved)
    Write-Host "TARGETS $($deviceLabels -join '; ') (open handles at attach: $($openHandles.Count))"

    if ($WatchModule) {
        $sb = Join-Path $repo 'target\debug\sbprobe.exe'
        $wpsi = [Diagnostics.ProcessStartInfo]::new($sb)
        foreach ($a in @('module', 'watch', $WatchModule) + $WatchCaps + @('--interval-ms', '250', '--duration-s', "$($MaxSeconds + 5)", '--out', $labelPath)) { $wpsi.ArgumentList.Add($a) }
        $wpsi.UseShellExecute = $false
        $wpsi.CreateNoWindow = $true
        $watch = [Diagnostics.Process]::Start($wpsi)
    }

    $deadline = [DateTime]::UtcNow.AddSeconds($MaxSeconds)
    $restoredAt = $null
    $stopReason = 'max-seconds'
    while ([DateTime]::UtcNow -lt $deadline) {
        Read-CdbOutput 250
        if ($S.Eof -or $S.Proc.HasExited) { $stopReason = 'cdb-exited'; break }
        if ($target.HasExited) { $stopReason = 'target-exited'; break }
        if ($StopFile -and (Test-Path -LiteralPath $StopFile)) { $stopReason = 'stop-file'; break }
        if ($WatchModule -and (Test-Path -LiteralPath $labelPath)) {
            $initial = @{}; $current = @{}; $changed = @{}
            foreach ($l in [IO.File]::ReadAllLines($labelPath)) {
                try { $e = $l | ConvertFrom-Json -AsHashtable } catch { continue }
                if ($e['kind'] -eq 'initial') { foreach ($k in $e['values'].Keys) { $initial[$k] = $e['values'][$k]; $current[$k] = $e['values'][$k] } }
                elseif ($e['kind'] -eq 'change') { $current[$e['cap']] = $e['to']; $changed[$e['cap']] = $true }
            }
            $done = $initial.Count -gt 0 -and @($initial.Keys | Where-Object { -not $changed.ContainsKey($_) -or $current[$_] -ne $initial[$_] }).Count -eq 0
            if ($done -and -not $restoredAt) { $restoredAt = [DateTime]::UtcNow }
            if (-not $done) { $restoredAt = $null }
            if ($StopWhenRestored -and $restoredAt -and ([DateTime]::UtcNow - $restoredAt).TotalSeconds -ge 3) { $stopReason = 'restored'; break }
        }
    }
} catch {
    $failure = $_.Exception.Message
} finally {
    $stopMs = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    if ($null -ne $S.Proc -and -not $S.Proc.HasExited) { $detached = Invoke-Detach }
    if ($null -ne $watch -and -not $watch.HasExited) { $watch.Kill() } # our own read-only sbprobe
    $raw.Dispose()
    if ($null -ne $log) { $log.Dispose() }

    # Parse, scan, delete. The parsed capture is written only if the canary scan is clean.
    $rawLines = if (Test-Path -LiteralPath $rawPath) { [IO.File]::ReadAllLines($rawPath) } else { @() }
    $labelLines = if (Test-Path -LiteralPath $labelPath) { [IO.File]::ReadAllLines($labelPath) } else { @() }
    $capture = ConvertTo-AppCapture -RawLines $rawLines -LabelLines $labelLines -ProcessName "$($target.ProcessName).exe" `
        -Arch $arch -Devices $deviceLabels -StartMs $startMs -StopMs $stopMs
    $capture['stop_reason'] = $stopReason
    $tmpCapture = Join-Path $runDir 'capture.json'
    $capture | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $tmpCapture -Encoding utf8
    $names = 0
    if (Test-Path -LiteralPath $logPath) {
        # Device names, !handle name lines and file paths, except cdb's own install files and
        # its load/unload notices for this capture's own script.
        $named = @([IO.File]::ReadAllLines($logPath) | Where-Object {
                $_ -match '\\Device\\|^\s*Name\s|[A-Za-z]:\\' -and $_ -notmatch 'WindowsApps\\Microsoft\.WinDbg_' -and
                -not $_.Contains("'$js'") })
        $names = $named.Count
        # -Diagnostic is for dry runs against our own process: show what was flagged.
        $named | Select-Object -First 5 | ForEach-Object { Write-Host "  flagged log line: $_" }
    }
    $hits = @(Find-CanaryHits -Phrase $Canary -Path @($rawPath, $logPath, $labelPath, $tmpCapture))
    if ($hits.Count -eq 0) { Move-Item -LiteralPath $tmpCapture -Destination $outFile -Force }
    Remove-Item -LiteralPath $runDir -Recurse -Force -ErrorAction SilentlyContinue
    $rawGone = -not (Test-Path -LiteralPath $runDir)

    $c = $capture['call_counts']
    $countText = if ($c) { ($c.GetEnumerator() | Sort-Object Name | ForEach-Object { "$($_.Name)=$($_.Value)" }) -join ' ' } else { 'none' }
    Write-Host "STOP $stopReason after $([math]::Round(($stopMs - $startMs) / 1000, 1)) s; calls kept=$(@($capture['calls']).Count) dropped=$($capture['dropped'])"
    Write-Host "COUNTS $countText"
    if ($Diagnostic) { Write-Host "names in log=$names" }
    Write-Host "canary hits=$($hits.Count)$(if ($hits.Count) { ' (' + (($hits | ForEach-Object { "$($_.File):$($_.Method)" }) -join ', ') + ')' })"
    Write-Host $(if ($rawGone) { 'raw deleted' } else { "raw NOT deleted: $runDir" })
    Write-Host $(if ($hits.Count -eq 0) { "capture: $outFile" } else { 'capture deleted (canary hit): FAIL' })
    if (-not $detached) { Write-Host "DETACH FAILED: cdb pid $($S.Proc.Id) is still attached to $($target.ProcessName); it was not killed." }
}
if ($failure) { Write-Host "FAIL: $failure"; exit 1 }
if (-not $detached) { exit 3 }
if ($hits.Count -gt 0 -or -not $rawGone) { exit 2 }
exit 0
