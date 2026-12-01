# Switchboard app capture: parser and canary scanner, dot-sourced by app-capture.ps1 and
# test-app-capture.ps1. Pure functions over text; they open no device and start no process.
Set-StrictMode -Version Latest

$script:AppCaptureFunctions = @(
    'HidD_SetFeature', 'HidD_SetOutputReport', 'HidD_GetFeature', 'HidD_GetInputReport',
    'WriteFile', 'IOCTL_HID_SET_FEATURE', 'IOCTL_HID_SET_OUTPUT_REPORT',
    'IOCTL_HID_GET_FEATURE', 'IOCTL_HID_GET_INPUT_REPORT'
)

function Get-KeyboardUsage([char]$Char) {
    # HID keyboard page (0x07) usage ids for the characters a canary phrase may use.
    $c = [char]::ToLowerInvariant($Char)
    if ($c -ge [char]'a' -and $c -le [char]'z') { return 0x04 + ([int]$c - [int][char]'a') }
    if ($c -ge [char]'1' -and $c -le [char]'9') { return 0x1E + ([int]$c - [int][char]'1') }
    if ($c -eq [char]'0') { return 0x27 }
    if ($c -eq [char]' ') { return 0x2C }
    return $null
}

function ConvertTo-HexString([byte[]]$Bytes) {
    return ([System.BitConverter]::ToString($Bytes) -replace '-', '').ToLowerInvariant()
}

function Get-CanaryNeedles([string]$Phrase) {
    # The phrase itself, plus each word of 4+ letters, in every form typed text could take in a
    # log: plain text, ASCII and UTF-16LE bytes, and HID keyboard usage ids.
    $items = @($Phrase.Trim()) + @($Phrase.Split(' ', [StringSplitOptions]::RemoveEmptyEntries) |
            Where-Object { $_ -match '^[A-Za-z]{4,}$' })
    foreach ($s in ($items | Select-Object -Unique)) {
        $usage = @($s.ToCharArray() | ForEach-Object { Get-KeyboardUsage $_ })
        if ($usage -contains $null) { throw "Canary '$Phrase' has a character with no keyboard usage id." }
        [pscustomobject]@{
            Text      = $s
            AsciiHex  = ConvertTo-HexString ([Text.Encoding]::ASCII.GetBytes($s.ToLowerInvariant()))
            Utf16Hex  = ConvertTo-HexString ([Text.Encoding]::Unicode.GetBytes($s.ToLowerInvariant()))
            UsageHex  = ConvertTo-HexString ([byte[]]$usage)
            UsageSeq  = [int[]]$usage
        }
    }
}

function Get-NewKeySequence([string[]]$HexReports) {
    # Replays keyboard-shaped reports (8 bytes, or 9 with a report id) as key presses: each key
    # that is down in a report and was not down in the one before is appended once.
    $seq = [System.Collections.Generic.List[int]]::new()
    $prev = @()
    foreach ($hex in $HexReports) {
        if ($hex.Length -ne 16 -and $hex.Length -ne 18) { continue }
        $bytes = [Convert]::FromHexString($hex)
        $first = if ($bytes.Length -eq 9) { 3 } else { 2 }
        $down = @($bytes[$first..($bytes.Length - 1)] | Where-Object { $_ -ne 0 })
        foreach ($k in $down) { if ($prev -notcontains $k) { $seq.Add([int]$k) } }
        $prev = $down
    }
    return , $seq.ToArray()
}

function Test-Subsequence([int[]]$Haystack, [int[]]$Needle) {
    if ($Needle.Length -eq 0 -or $Haystack.Length -lt $Needle.Length) { return $false }
    for ($i = 0; $i -le $Haystack.Length - $Needle.Length; $i++) {
        $match = $true
        for ($j = 0; $j -lt $Needle.Length; $j++) {
            if ($Haystack[$i + $j] -ne $Needle[$j]) { $match = $false; break }
        }
        if ($match) { return $true }
    }
    return $false
}

function Find-CanaryHits {
    # Returns one object per (file, method, needle) hit; never the surrounding content.
    param([Parameter(Mandatory)][string]$Phrase, [Parameter(Mandatory)][string[]]$Path)
    $needles = @(Get-CanaryNeedles $Phrase)
    foreach ($file in $Path) {
        if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { continue }
        $name = Split-Path $file -Leaf
        $text = [IO.File]::ReadAllText($file)
        $lower = $text.ToLowerInvariant()
        # Hex runs of 4+ bytes, spaced ("11 01 07") or not ("110107"), joined per run.
        $hexRuns = @([regex]::Matches($lower, '(?:[0-9a-f]{2} ?){4,}') |
                ForEach-Object { $_.Value -replace ' ', '' })
        $reports = @([regex]::Matches($lower, '"(?:hex|data)"\s*:\s*"([0-9a-f ]*)"') |
                ForEach-Object { $_.Groups[1].Value -replace ' ', '' })
        $keys = Get-NewKeySequence $reports
        foreach ($n in $needles) {
            if ($lower.Contains($n.Text.ToLowerInvariant())) { [pscustomobject]@{ File = $name; Method = 'text'; Needle = $n.Text } }
            foreach ($form in 'AsciiHex', 'Utf16Hex', 'UsageHex') {
                $h = $n.$form
                if (@($hexRuns | Where-Object { $_.Contains($h) }).Count -gt 0) {
                    [pscustomobject]@{ File = $name; Method = $form; Needle = $n.Text }
                }
            }
            if (Test-Subsequence $keys $n.UsageSeq) { [pscustomobject]@{ File = $name; Method = 'keyboard-reports'; Needle = $n.Text } }
        }
    }
}

function ConvertTo-AppCapture {
    # Keeps only well-formed calls on the target collections; drops everything else by count.
    param(
        [string[]]$RawLines = @(),
        [string[]]$LabelLines = @(),
        [Parameter(Mandatory)][string]$ProcessName,
        [Parameter(Mandatory)][string]$Arch,
        [Parameter(Mandatory)][string[]]$Devices,
        [Parameter(Mandatory)][long]$StartMs,
        [Parameter(Mandatory)][long]$StopMs
    )
    $calls = [System.Collections.Generic.List[object]]::new()
    $dropped = 0
    $summary = $null
    foreach ($line in $RawLines) {
        if ([string]::IsNullOrWhiteSpace($line)) { continue }
        try { $o = $line | ConvertFrom-Json -AsHashtable } catch { $dropped++; continue }
        switch ($o['kind']) {
            'call' {
                $hex = [string]$o['hex']
                $ok = ($Devices -contains [string]$o['dev']) -and
                ($script:AppCaptureFunctions -contains [string]$o['fn']) -and
                (@('out', 'in') -contains [string]$o['dir']) -and
                ($hex -match '^([0-9a-f]{2})*$') -and ($o['t'] -is [long] -or $o['t'] -is [int] -or $o['t'] -is [double])
                if (-not $ok) { $dropped++; continue }
                $entry = [ordered]@{
                    t_ms = [long]$o['t'] - $StartMs
                    fn   = [string]$o['fn']
                    dev  = [string]$o['dev']
                    dir  = [string]$o['dir']
                    data = (($hex -split '(..)' | Where-Object { $_ }) -join ' ').ToUpperInvariant()
                }
                if ($o.ContainsKey('ok')) { $entry['ok'] = [bool]$o['ok'] }
                $calls.Add($entry)
            }
            'summary' { $summary = $o['counts'] }
            'ready' { }
            default { $dropped++ }
        }
    }
    $labels = foreach ($line in $LabelLines) {
        if ([string]::IsNullOrWhiteSpace($line)) { continue }
        try { $l = $line | ConvertFrom-Json -AsHashtable } catch { continue }
        $entry = [ordered]@{ t_ms = [long]$l['t'] - $StartMs; kind = [string]$l['kind'] }
        foreach ($k in 'cap', 'from', 'to', 'values') { if ($l.ContainsKey($k)) { $entry[$k] = $l[$k] } }
        $entry
    }
    return [ordered]@{
        format      = 'switchboard-app-capture/0'
        source      = 'cdb breakpoints on hid.dll and KERNELBASE report calls'
        process     = $ProcessName
        arch        = $Arch
        devices     = $Devices
        duration_ms = $StopMs - $StartMs
        calls       = @($calls)
        labels      = @($labels)
        dropped     = $dropped
        call_counts = $summary
    }
}
