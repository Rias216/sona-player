#requires -Version 5.1
<#
.SYNOPSIS
    Reproducible compatibility smoke test for a Sona release build.

.DESCRIPTION
    Checks the executable's import table, runs the headless --compat-check
    diagnostics, and optionally launches the UI for a few seconds.  Designed to
    run on a clean Windows 10/11 machine, in Windows Sandbox, or on a CI runner.

.PARAMETER Exe
    Path to sona.exe. Defaults to target\x86_64-pc-windows-msvc\release\sona.exe.

.PARAMETER OutDir
    Directory for the report and temporary data.  Defaults to .compat.

.PARAMETER AllowNoGpu
    Treat a missing Direct3D adapter as a warning.  Use only for headless CI;
    the UI needs a usable DXGI-enumerated Direct3D adapter.

.PARAMETER AllowNoAudio
    Treat a missing audio endpoint as a warning.  Use for headless CI.

.PARAMETER Launch
    Also start the UI, wait for its window, and close it cleanly.

.PARAMETER LaunchSeconds
    How long the UI must stay alive when -Launch is used (default 8).

.PARAMETER SkipImports
    Explicitly skip the built-in PE import-table inspection.

.EXAMPLE
    .\scripts\compat-test.ps1

.EXAMPLE
    .\scripts\compat-test.ps1 -Exe .\dist\Sona-0.1.0-win64\sona.exe -Launch
#>
[CmdletBinding()]
param(
    [string]$Exe,
    [string]$OutDir,
    [switch]$AllowNoGpu,
    [switch]$AllowNoAudio,
    [switch]$AllowNoMedia,
    [switch]$Launch,
    [int]$LaunchSeconds = 8,
    [switch]$SkipImports
)

$ErrorActionPreference = "Stop"
if (-not $Exe) { $Exe = Join-Path $PSScriptRoot '..\target\x86_64-pc-windows-msvc\release\sona.exe' }
if (-not $OutDir) { $OutDir = Join-Path $PSScriptRoot '..\.compat' }
$script:Failures = New-Object System.Collections.Generic.List[string]
$script:Warnings = New-Object System.Collections.Generic.List[string]

function Write-Step([string]$Message) {
    Write-Host ""
    Write-Host "== $Message" -ForegroundColor Cyan
}

function Write-Pass([string]$Message) {
    Write-Host "  PASS  $Message" -ForegroundColor Green
}

function Write-Warn([string]$Message) {
    Write-Host "  WARN  $Message" -ForegroundColor Yellow
    $script:Warnings.Add($Message) | Out-Null
}

function Write-Fail([string]$Message) {
    Write-Host "  FAIL  $Message" -ForegroundColor Red
    $script:Failures.Add($Message) | Out-Null
}

function Get-NativePeImports([string]$Path) {
    # No SDK or external inspector is available on a clean Windows image.
    $stream = [IO.File]::OpenRead($Path)
    $reader = New-Object IO.BinaryReader($stream)
    try {
        if ($reader.ReadUInt16() -ne 0x5a4d) { throw 'Invalid MZ signature' }
        $stream.Position = 0x3c
        $pe = $reader.ReadUInt32()
        $stream.Position = $pe
        if ($reader.ReadUInt32() -ne 0x4550) { throw 'Invalid PE signature' }
        if ($reader.ReadUInt16() -ne 0x8664) { throw 'Expected x64 executable' }
        $count = $reader.ReadUInt16()
        $stream.Position = $pe + 20
        $optionalSize = $reader.ReadUInt16()
        $optional = $pe + 24
        $stream.Position = $optional
        if ($reader.ReadUInt16() -ne 0x20b) { throw 'Expected PE32+' }
        $sections = @()
        $stream.Position = $optional + $optionalSize
        for ($i = 0; $i -lt $count; $i++) {
            $base = $stream.Position
            $stream.Position = $base + 8
            $virtualSize = $reader.ReadUInt32()
            $rva = $reader.ReadUInt32()
            $rawSize = $reader.ReadUInt32()
            $raw = $reader.ReadUInt32()
            $sections += @{ Rva=$rva; Size=[Math]::Max($virtualSize,$rawSize); Raw=$raw }
            $stream.Position = $base + 40
        }
        function Get-Offset([uint32]$Rva) {
            foreach ($section in $sections) {
                if ($Rva -ge $section.Rva -and $Rva -lt ($section.Rva + $section.Size)) {
                    return [long]($section.Raw + $Rva - $section.Rva)
                }
            }
            throw "Invalid PE RVA: $Rva"
        }
        $result = @{ Static=@{}; Delay=@{} }
        foreach ($entry in @(@{Index=1; Kind='Static'; Stride=20; Name=12}, @{Index=13; Kind='Delay'; Stride=32; Name=4})) {
            $stream.Position = $optional + 112 + 8 * $entry.Index
            $rva = $reader.ReadUInt32()
            $size = $reader.ReadUInt32()
            if ($rva -eq 0) { continue }
            $base = Get-Offset $rva
            $terminated = $false
            for ($pos = 0; $pos -lt $size; $pos += $entry.Stride) {
                $stream.Position = $base + $pos + $entry.Name
                $nameRva = $reader.ReadUInt32()
                if ($nameRva -eq 0) { $terminated = $true; break }
                $stream.Position = Get-Offset $nameRva
                $name = ''
                do {
                    $byte = $reader.ReadByte()
                    if ($byte) { $name += [char]$byte }
                    if ($name.Length -gt 260) { throw 'Invalid import name' }
                } while ($byte)
                $result[$entry.Kind][$name.ToLowerInvariant()] = $true
            }
            if (-not $terminated) { throw 'Unterminated import table' }
        }
        return $result
    }
    finally { $reader.Dispose(); $stream.Dispose() }
}

$exePath = [System.IO.Path]::GetFullPath($Exe)
$outPath = [System.IO.Path]::GetFullPath($OutDir)
New-Item -ItemType Directory -Force -Path $outPath | Out-Null

Write-Step "Executable"
if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
    Write-Fail "executable not found: $exePath"
    Write-Host ""
    Write-Host "Compatibility test failed." -ForegroundColor Red
    exit 1
}
$exeItem = Get-Item -LiteralPath $exePath
$hash = (Get-FileHash -LiteralPath $exePath -Algorithm SHA256).Hash
$version = $exeItem.VersionInfo
Write-Host "  path:    $exePath"
Write-Host "  size:    $($exeItem.Length) bytes"
Write-Host "  sha256:  $hash"
Write-Host "  version: $($version.FileVersion) / $($version.ProductVersion)"
if (-not $version.FileVersion) { Write-Fail 'Release version resource is missing' }
Write-Pass "executable present"

Write-Step "Import table"
if ($SkipImports) {
    Write-Warn "Import inspection explicitly skipped"
}
else {
    $imports = Get-NativePeImports $exePath
    $static = @($imports.Static.Keys | Sort-Object)
    $delay = @($imports.Delay.Keys | Sort-Object)
    if ($static.Count -eq 0) {
        Write-Fail "could not parse any static imports"
    }
    else {
        Write-Host "  static:  $($static -join ', ')"
        if ($delay.Count -gt 0) {
            Write-Host "  delay:   $($delay -join ', ')"
        }
    }

    $system = @('kernel32.dll','ntdll.dll','advapi32.dll','bcrypt.dll','bcryptprimitives.dll',
        'ole32.dll','oleaut32.dll','user32.dll','dwmapi.dll','dwrite.dll','gdi32.dll',
        'shell32.dll','comctl32.dll','dxgi.dll','imm32.dll','dcomp.dll','d3d11.dll',
        'ws2_32.dll','avrt.dll','mfplat.dll','icuuc.dll','shcore.dll','propsys.dll',
        'secur32.dll','crypt32.dll','version.dll','winmm.dll','rpcrt4.dll','combase.dll')
    $unexpected = @(@($static) + @($delay) | Where-Object { $_ -notin $system -and $_ -notmatch '^(api|ext)-ms-win-' })
    if ($unexpected.Count) { Write-Fail "Unreviewed DLL dependencies: $($unexpected -join ', ')" }
    @{static=$static; delay=$delay; sha256=$hash} | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $outPath 'imports.json') -Encoding utf8
    $forbiddenPattern = '^(vcruntime|msvcp|concrt|ucrtbase|api-ms-win-crt)'
    $forbidden = @(@($static) + @($delay) | Where-Object { $_ -match $forbiddenPattern })
    if ($forbidden.Count -gt 0) {
        Write-Fail "dynamic C/C++ runtime imports remain: $($forbidden -join ', ')"
    }
    else {
        Write-Pass "no VCRUNTIME/MSVCP/UCRT imports (static CRT)"
    }

    # Unmodified GPUI uses the ICU DLL shipped with supported Windows versions.
    if ($static -contains "mfplat.dll") {
        Write-Fail "mfplat.dll is a load-time import; it must be delay-loaded"
    }
    else {
        Write-Pass "mfplat.dll is not a load-time import"
    }
}

# EXE alone, Unicode path, and unrelated working directory exercise portability.
$sourceExePath = $exePath
$isolated = Join-Path $outPath ("isolated-" + [guid]::NewGuid().ToString("N") + "-" + [char]0x017c)
New-Item -ItemType Directory -Path $isolated | Out-Null
Copy-Item -LiteralPath $exePath -Destination (Join-Path $isolated 'sona.exe')
$exePath = Join-Path $isolated 'sona.exe'
Write-Step "Headless diagnostics (--compat-check)"
$reportPath = Join-Path $outPath "compat-report.json"
$dataPath = Join-Path $outPath ("data-" + [guid]::NewGuid().ToString("N"))
Remove-Item -LiteralPath $reportPath -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $dataPath | Out-Null

$previous = @{}
foreach ($name in @("SONA_COMPAT_REPORT", "SONA_DATA_DIR", "SONA_NO_DIALOG",
                    "SONA_COMPAT_ALLOW_NO_GPU", "SONA_COMPAT_ALLOW_NO_AUDIO", "SONA_COMPAT_ALLOW_NO_MEDIA")) {
    $previous[$name] = [Environment]::GetEnvironmentVariable($name, "Process")
}
try {
    $env:SONA_COMPAT_REPORT = $reportPath
    $env:SONA_DATA_DIR = $dataPath
    $env:SONA_NO_DIALOG = "1"
    if ($AllowNoMedia) { $env:SONA_COMPAT_ALLOW_NO_MEDIA = "1" } else { Remove-Item Env:SONA_COMPAT_ALLOW_NO_MEDIA -ErrorAction SilentlyContinue }
    if ($AllowNoGpu) { $env:SONA_COMPAT_ALLOW_NO_GPU = "1" } else { Remove-Item Env:SONA_COMPAT_ALLOW_NO_GPU -ErrorAction SilentlyContinue }
    if ($AllowNoAudio) { $env:SONA_COMPAT_ALLOW_NO_AUDIO = "1" } else { Remove-Item Env:SONA_COMPAT_ALLOW_NO_AUDIO -ErrorAction SilentlyContinue }

    $process = Start-Process -FilePath $exePath -ArgumentList "--compat-check" -WindowStyle Hidden -WorkingDirectory $env:TEMP -PassThru
    if (-not $process.WaitForExit(60000)) {
        $process.Kill()
        throw "compat-check timed out after 60 seconds"
    }
    $process.WaitForExit()
    Write-Host "  exit:    $($process.ExitCode)"
    if ($process.ExitCode -ne 0) {
        Write-Fail "compat-check exited with $($process.ExitCode)"
    }
    if (-not (Test-Path -LiteralPath $reportPath)) {
        Write-Fail "compat report was not written: $reportPath"
    }
    else {
        $report = Get-Content -LiteralPath $reportPath -Raw | ConvertFrom-Json
        foreach ($check in $report.checks) {
            switch ($check.status) {
                "pass" { Write-Pass "$($check.name): $($check.detail)" }
                "warn" { Write-Warn "$($check.name): $($check.detail)" }
                default { Write-Fail "$($check.name): $($check.detail)" }
            }
        }
        if (-not $report.ok) {
            Write-Fail "compat report reports ok=false"
        }
        else {
            Write-Pass "compat report ok=true"
        }
    }
}
finally {
    foreach ($name in $previous.Keys) {
        [Environment]::SetEnvironmentVariable($name, $previous[$name], "Process")
    }
}

if ($Launch) {
    Write-Step "UI launch smoke test"
    $launchData = Join-Path $outPath ("launch-data-" + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $launchData | Out-Null
    $previousData = $env:SONA_DATA_DIR
    $previousDialog = $env:SONA_NO_DIALOG
    try {
        $env:SONA_DATA_DIR = $launchData
        $env:SONA_NO_DIALOG = "1"
        # Sandbox maps the original release folder read-only. Exercise that
        # installation here; the headless stage already ran the isolated EXE.
        $ui = Start-Process -FilePath $sourceExePath -WorkingDirectory $env:TEMP -PassThru
        $deadline = (Get-Date).AddSeconds(20)
        $windowSeen = $false
        while ((Get-Date) -lt $deadline) {
            Start-Sleep -Milliseconds 250
            $ui.Refresh()
            if ($ui.HasExited) { break }
            if ($ui.MainWindowTitle -eq "Sona") { $windowSeen = $true; break }
        }
        if ($ui.HasExited) {
            Write-Fail "UI exited during startup (exit code $($ui.ExitCode))"
        }
        elseif (-not $windowSeen) {
            Write-Fail "UI did not open a window titled 'Sona' within 20 seconds"
        }
        else {
            Write-Pass "UI window opened"
            Start-Sleep -Seconds $LaunchSeconds
            $ui.Refresh()
            if ($ui.HasExited) {
                Write-Fail "UI exited during the $LaunchSeconds second smoke window"
            }
            else {
                Write-Pass "UI stayed alive for $LaunchSeconds seconds"
            }
        }
        $ui.Refresh()
        if (-not $ui.HasExited) {
            $null = $ui.CloseMainWindow()
            if (-not $ui.WaitForExit(10000)) {
                Write-Warn "UI did not close within 10 seconds; terminating test process"
                Stop-Process -Id $ui.Id -Force -ErrorAction SilentlyContinue
            }
        }
        $log = Join-Path $launchData "logs\sona.log"
        if (Test-Path -LiteralPath $log) {
            Write-Warn "log written during launch: $log"
            Get-Content -LiteralPath $log -Tail 20 | ForEach-Object { Write-Host "    $_" }
        }
    }
    finally {
        $env:SONA_DATA_DIR = $previousData
        $env:SONA_NO_DIALOG = $previousDialog
    }
}

Write-Step "Result"
if ($script:Failures.Count -gt 0) {
    Write-Host "Compatibility test failed with $($script:Failures.Count) failure(s):" -ForegroundColor Red
    $script:Failures | ForEach-Object { Write-Host "  - $_" -ForegroundColor Red }
    if ($script:Warnings.Count -gt 0) {
        Write-Host "Warnings:" -ForegroundColor Yellow
        $script:Warnings | ForEach-Object { Write-Host "  - $_" -ForegroundColor Yellow }
    }
    exit 1
}

Write-Host "Compatibility test passed." -ForegroundColor Green
if ($script:Warnings.Count -gt 0) {
    Write-Host "Warnings:" -ForegroundColor Yellow
    $script:Warnings | ForEach-Object { Write-Host "  - $_" -ForegroundColor Yellow }
}
exit 0
