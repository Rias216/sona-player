#requires -Version 5.1
<#
.SYNOPSIS
    Launch the compatibility test in a fresh Windows Sandbox.

.DESCRIPTION
    Generates a Windows Sandbox configuration with absolute host paths and
    starts it.  Inside the sandbox the release is mapped read-only to C:\Sona,
    this scripts folder to C:\scripts, and a writable output folder to C:\out.
    The logon command runs compat-test.ps1 and pauses so the results are visible.

    Requires Windows 10/11 Pro, Enterprise or Education with the Windows
    Sandbox optional feature enabled and virtualization available.

.PARAMETER ReleaseDir
    Folder containing sona.exe.  Defaults to the newest dist\Sona-*-win64 folder.

.PARAMETER OutDir
    Host folder for sandbox results.  Defaults to .compat-sandbox.

.PARAMETER WsbPath
    Where to write the generated .wsb file.  Defaults to the temp folder.
#>
[CmdletBinding()]
param(
    [string]$ReleaseDir,
    [switch]$Offline,
    [switch]$GenerateOnly,
    [string]$OutDir,
    [string]$WsbPath
)

$ErrorActionPreference = "Stop"
$root = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
if (-not $OutDir) { $OutDir = Join-Path $root '.compat-sandbox' }
if (-not $WsbPath) { $WsbPath = Join-Path $env:TEMP 'sona-compat-sandbox.wsb' }

if (-not $ReleaseDir) {
    $candidates = Get-ChildItem -LiteralPath (Join-Path $root "dist") -Directory -Filter "Sona-*-win64" -ErrorAction SilentlyContinue |
        Sort-Object Name -Descending
    if (-not $candidates) {
        throw "No dist\Sona-*-win64 folder found. Run scripts\package.ps1 first, or pass -ReleaseDir."
    }
    $ReleaseDir = $candidates[0].FullName
}
$release = [System.IO.Path]::GetFullPath($ReleaseDir)
if (-not (Test-Path -LiteralPath (Join-Path $release "sona.exe"))) {
    throw "sona.exe not found in $release"
}

$out = [System.IO.Path]::GetFullPath($OutDir)
New-Item -ItemType Directory -Force -Path $out | Out-Null

$sandboxExe = Join-Path $env:WINDIR "System32\WindowsSandbox.exe"
$templatePath = Join-Path $PSScriptRoot "compat-sandbox.wsb.template"
$template = Get-Content -LiteralPath $templatePath -Raw
$template = $template.Replace("{{NETWORKING}}", $(if ($Offline) { "Disable" } else { "Default" }))
$wsb = $template.Replace("{{RELEASE_DIR}}", [System.Security.SecurityElement]::Escape($release))
$wsb = $wsb.Replace("{{SCRIPTS_DIR}}", [System.Security.SecurityElement]::Escape((Resolve-Path $PSScriptRoot).Path))
$wsb = $wsb.Replace("{{OUT_DIR}}", [System.Security.SecurityElement]::Escape($out))
Set-Content -LiteralPath $WsbPath -Value $wsb -Encoding utf8

Write-Host "Release: $release"
Write-Host "Output:  $out"
Write-Host "Config:  $WsbPath"
if ($GenerateOnly) { return }
if (-not (Test-Path -LiteralPath $sandboxExe)) {
    throw "Windows Sandbox is not installed. Generated configuration is ready for a Sandbox-capable host."
}
Write-Host "Starting Windows Sandbox..."
Start-Process -FilePath $sandboxExe -WindowStyle Hidden -ArgumentList "`"$WsbPath`""
