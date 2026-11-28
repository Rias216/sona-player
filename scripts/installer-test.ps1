#requires -Version 5.1
<# Installs, repairs and uninstalls in an isolated directory. Refuses to touch
   an existing Sona installation. Run on a clean Windows snapshot as well. #>
[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][string]$Setup,
    [Parameter(Mandatory=$true)][string]$ExpectedExe,
    [string]$OutDir,
    [switch]$Launch,
    [switch]$AllowNoAudio
)
$ErrorActionPreference = 'Stop'
$setupPath = (Resolve-Path -LiteralPath $Setup).Path
$expectedHash = (Get-FileHash -LiteralPath $ExpectedExe -Algorithm SHA256).Hash
$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{8F098BC4-FA55-4BA1-8740-76C0CBDBD708}_is1'
if (Test-Path -LiteralPath $uninstallKey) { throw 'Existing Sona installation found; use a clean Windows snapshot.' }
if (-not $OutDir) { $OutDir = Join-Path $PSScriptRoot '..\.compat' }
$out = [IO.Path]::GetFullPath((Join-Path $OutDir ('installer-' + [guid]::NewGuid().ToString('N'))))
$installDir = Join-Path $out ('Sona install ' + [char]0x017c)
$userData = Join-Path $out 'user-data'
New-Item -ItemType Directory -Force -Path $userData | Out-Null
$marker = Join-Path $userData 'preserve.txt'
Set-Content -LiteralPath $marker -Value 'Preserve user data'
$group = 'Sona'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) "$group\Sona.lnk"
if (Test-Path -LiteralPath $shortcut) { throw 'Existing Sona shortcut found; use a clean snapshot.' }

function Invoke-SetupProcess([string]$File, [string[]]$Arguments) {
    $process = Start-Process -FilePath $File -ArgumentList $Arguments -WindowStyle Hidden -PassThru
    if (-not $process.WaitForExit(120000)) {
        $process.Kill()
        throw 'Installer process timed out'
    }
    $process.WaitForExit()
    if ($process.ExitCode -ne 0) { throw "Installer process failed: $($process.ExitCode)" }
}

$installed = $false
$persistedLibraries = @()
try {
    foreach ($phase in @('install','repair')) {
        Invoke-SetupProcess $setupPath @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART','/SP-',
            ('/DIR="' + $installDir + '"'), ('/GROUP="' + $group + '"'),
            ('/LOG="' + (Join-Path $out "$phase.log") + '"'))
        $installed = $true
        if (-not (Select-String -LiteralPath (Join-Path $out "$phase.log") -SimpleMatch 'Sona prerequisite check passed' -Quiet)) {
            throw 'Setup did not pass its prerequisite check'
        }
        if (-not (Test-Path -LiteralPath $uninstallKey)) { throw 'Per-user uninstall registration missing' }
        if (-not (Test-Path -LiteralPath $shortcut)) { throw 'Start Menu shortcut missing' }
        if ((Get-FileHash -LiteralPath (Join-Path $installDir 'sona.exe')).Hash -ne $expectedHash) {
            throw 'Installed EXE differs from portable release'
        }
        if ((Get-Content -LiteralPath $marker -Raw).Trim() -ne 'Preserve user data') { throw 'User data changed' }
        Write-Host "PASS $phase, shortcut, per-user registration, executable hash, data preservation"
    }
    $testArguments = @('-NoProfile','-ExecutionPolicy','Bypass','-File',
        (Join-Path $PSScriptRoot 'compat-test.ps1'), '-Exe', (Join-Path $installDir 'sona.exe'),
        '-OutDir', (Join-Path $out 'compat'))
    # Invoke directly so paths with spaces remain individual arguments.
    if ($Launch) { $testArguments += '-Launch' }
    if ($AllowNoAudio) { $testArguments += '-AllowNoAudio' }
    & powershell.exe @testArguments
    if ($LASTEXITCODE -ne 0) { throw 'Installed application compatibility check failed' }
    $persistedLibraries = @(Get-ChildItem -LiteralPath (Join-Path $out 'compat') -Recurse -Filter library.json |
        ForEach-Object { @{Path=$_.FullName; Hash=(Get-FileHash -LiteralPath $_.FullName).Hash} })
    if ($Launch -and $persistedLibraries.Count -eq 0) { throw 'UI did not persist a library in the isolated data directory' }
}
finally {
    $uninstaller = Join-Path $installDir 'unins000.exe'
    if ($installed -and (Test-Path -LiteralPath $uninstaller)) {
        Invoke-SetupProcess $uninstaller @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART',
            ('/LOG="' + (Join-Path $out 'uninstall.log') + '"'))
    }
}
# Inno's temporary uninstaller process may finish cleanup just after its parent.
$deadline = (Get-Date).AddSeconds(10)
while ((Test-Path -LiteralPath (Join-Path $installDir 'sona.exe')) -and (Get-Date) -lt $deadline) {
    Start-Sleep -Milliseconds 100
}
if (Test-Path -LiteralPath (Join-Path $installDir 'sona.exe')) { throw 'Uninstall left the application executable' }
if (Test-Path -LiteralPath $uninstallKey) { throw 'Uninstall registration remains' }
if (Test-Path -LiteralPath $shortcut) { throw 'Start Menu shortcut remains' }
if (-not (Test-Path -LiteralPath $marker)) { throw 'Uninstall removed user data' }
foreach ($library in $persistedLibraries) {
    if (-not (Test-Path -LiteralPath $library.Path) -or
        (Get-FileHash -LiteralPath $library.Path).Hash -ne $library.Hash) {
        throw 'Uninstall changed or removed the persisted library/settings'
    }
}
Write-Host "PASS uninstall, shortcut cleanup and user data preservation. Results: $out"
