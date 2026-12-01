# Tests for app-capture-lib.ps1: the canary scanner must find a planted phrase in every form,
# find nothing in clean HID++ traffic, and the parser must keep only target calls.
# Synthetic files only: no device, no debugger, no keyboard input.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'app-capture-lib.ps1')

$phrase = 'zebra quartz 4791'
$dir = Join-Path ([IO.Path]::GetTempPath()) ("sb-app-capture-test-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $dir | Out-Null
$failures = [System.Collections.Generic.List[string]]::new()
function Assert([bool]$Condition, [string]$What) { if (-not $Condition) { $failures.Add($What) } }

try {
    $dev = '046d:c547 mi_02 col02 up_ff00:0002'
    $call = { param($hex) '{"kind":"call","t":1796099868260,"fn":"WriteFile","dev":"' + $dev + '","dir":"out","hex":"' + $hex + '"}' }
    $hidpp = @('11010b2b000000000000000000000000000000000000', '11010d0b00000000000000000000000000000000')

    # One planted file per form; each must hit with its own method.
    $usage = { param($s) ConvertTo-HexString ([byte[]]@($s.ToCharArray() | ForEach-Object { Get-KeyboardUsage $_ })) }
    $planted = [ordered]@{
        'text'             = "0:004> some cdb output`nuser typed: Zebra Quartz 4791`n"
        'AsciiHex'         = (& $call (ConvertTo-HexString ([Text.Encoding]::ASCII.GetBytes($phrase))))
        'Utf16Hex'         = (& $call (ConvertTo-HexString ([Text.Encoding]::Unicode.GetBytes($phrase))))
        'UsageHex'         = (& $call ('11' + (& $usage 'quartz') + '00'))
        'keyboard-reports' = $null
    }
    # Boot keyboard reports typing the phrase with rollover (next key down before release).
    $reports = [System.Collections.Generic.List[string]]::new()
    $prev = 0
    foreach ($ch in $phrase.ToCharArray()) {
        $k = Get-KeyboardUsage $ch
        $reports.Add((& $call ('0000{0:x2}{1:x2}00000000' -f $prev, $k)))
        $reports.Add((& $call ('0000{0:x2}0000000000' -f $k)))
        $prev = $k
    }
    $reports.Add((& $call '0000000000000000'))
    $planted['keyboard-reports'] = $reports -join "`n"

    $total = 0
    foreach ($method in $planted.Keys) {
        $f = Join-Path $dir "planted-$method.jsonl"
        Set-Content -LiteralPath $f -Value $planted[$method] -Encoding utf8
        $hits = @(Find-CanaryHits -Phrase $phrase -Path $f)
        $own = @($hits | Where-Object Method -EQ $method).Count
        Assert ($own -gt 0) "planted ${method}: no $method hit"
        $total += $hits.Count
        Write-Host ("planted {0,-17} hits={1} ({2})" -f $method, $hits.Count, (($hits | ForEach-Object { "$($_.Method):$($_.Needle)" }) -join ', '))
    }

    $clean = Join-Path $dir 'clean.jsonl'
    Set-Content -LiteralPath $clean -Value (($hidpp | ForEach-Object { & $call $_ }) -join "`n") -Encoding utf8
    $cleanHits = @(Find-CanaryHits -Phrase $phrase -Path $clean).Count
    Assert ($cleanHits -eq 0) "clean HID++ file: $cleanHits hits"
    Write-Host "synthetic canary: planted hits=$total, clean hits=$cleanHits"

    # Parser: target calls kept and formatted; other devices, functions and bad hex dropped.
    $lines = @(
        '{"kind":"ready","t":1000,"arch":"x64","targets":2,"breakpoints":8,"unresolved":2}'
        '{"kind":"call","t":1500,"fn":"WriteFile","dev":"' + $dev + '","dir":"out","hex":"11010b2b00"}'
        '{"kind":"call","t":1600,"fn":"HidD_GetFeature","dev":"' + $dev + '","dir":"in","ok":true,"hex":"0601"}'
        '{"kind":"call","t":1700,"fn":"WriteFile","dev":"046d:c232 up_ff00:0001","dir":"out","hex":"00"}'
        '{"kind":"call","t":1800,"fn":"ReadFile","dev":"' + $dev + '","dir":"in","hex":"00"}'
        '{"kind":"call","t":1900,"fn":"WriteFile","dev":"' + $dev + '","dir":"out","hex":"C:\\Users"}'
        '{"kind":"summary","t":2000,"counts":{"WriteFile.hit":12,"WriteFile.target":1}}'
    )
    $labels = @('{"t":1400,"qpc":1,"kind":"initial","values":{"dpi":1600}}', '{"t":1550,"qpc":2,"kind":"change","cap":"dpi","from":1600,"to":800}')
    $cap = ConvertTo-AppCapture -RawLines $lines -LabelLines $labels -ProcessName 'x.exe' -Arch 'x64' -Devices @($dev) -StartMs 1000 -StopMs 2500
    $json = $cap | ConvertTo-Json -Depth 8
    Assert (@($cap['calls']).Count -eq 2) "parser kept $(@($cap['calls']).Count) calls, expected 2"
    Assert ($cap['dropped'] -eq 3) "parser dropped $($cap['dropped']), expected 3"
    Assert ($cap['calls'][0]['data'] -eq '11 01 0B 2B 00') "parser data '$($cap['calls'][0]['data'])'"
    Assert ($cap['calls'][0]['t_ms'] -eq 500) "parser t_ms $($cap['calls'][0]['t_ms'])"
    Assert ($cap['calls'][1]['ok'] -eq $true) 'parser lost ok'
    Assert (@($cap['labels']).Count -eq 2 -and $cap['labels'][1]['to'] -eq 800) 'parser labels'
    Assert ($cap['call_counts']['WriteFile.hit'] -eq 12) 'parser counts'
    Assert ($json -notmatch '\\\\Device\\\\|[A-Za-z]:\\\\|c232') 'parser output carries a path or a non-target device'
    Write-Host "parser: kept=$(@($cap['calls']).Count) dropped=$($cap['dropped'])"
} finally {
    Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failures.Count -gt 0) {
    $failures | ForEach-Object { Write-Host "FAIL: $_" }
    exit 1
}
Write-Host 'app-capture tests: PASS'
