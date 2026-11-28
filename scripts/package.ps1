#requires -Version 5.1
<#
.SYNOPSIS
    Build and assemble a portable Sona release folder.

.DESCRIPTION
    Produces dist\Sona-<version>-win64\ containing sona.exe, documentation,
    font licenses and a generated third-party license bundle.  The executable
    is self-contained: no DLLs, installer or Visual C++ redistributable are
    required.

.PARAMETER SkipBuild
    Package an existing target\release\sona.exe instead of rebuilding.

.PARAMETER Zip
    Also create dist\Sona-<version>-win64.zip.

.PARAMETER OutDir
    Distribution root.  Defaults to dist.
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [switch]$Zip,
    [switch]$Installer,
    [string]$Iscc,
    [string]$OutDir
)

$ErrorActionPreference = "Stop"
$root = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
if (-not $OutDir) { $OutDir = Join-Path $root 'dist' }
$out = [System.IO.Path]::GetFullPath($OutDir)

if (-not $SkipBuild) {
    Write-Host "Building release executable..."
    Push-Location $root
    try {
        if ($env:SONA_SKIP_RESOURCES -or $env:RUSTFLAGS -or $env:CARGO_ENCODED_RUSTFLAGS -or $env:CARGO_BUILD_RUSTFLAGS -or $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS) {
            throw 'Remove Rust flag overrides before packaging; the repository sets the portable CPU and static CRT.'
        }
        & cargo build --release --locked --target x86_64-pc-windows-msvc --target-dir (Join-Path $root 'target')
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
    }
    finally {
        Pop-Location
    }
}

$exe = Join-Path $root "target\x86_64-pc-windows-msvc\release\sona.exe"
if (-not (Test-Path -LiteralPath $exe)) {
    throw "release executable not found: $exe"
}

$metadata = (& cargo metadata --locked --offline --manifest-path (Join-Path $root 'Cargo.toml') --no-deps --format-version 1 | ConvertFrom-Json)
if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed' }
$version = $metadata.packages[0].version
$packageName = "Sona-$version-win64"
$packageDir = [IO.Path]::GetFullPath((Join-Path $out $packageName))
if ((Split-Path $packageDir -Parent) -ne $out.TrimEnd('\','/')) { throw 'Package path escapes output root' }
if (Test-Path -LiteralPath $packageDir) {
    Remove-Item -LiteralPath $packageDir -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $packageDir | Out-Null

Write-Host "Assembling $packageDir..."
Copy-Item -LiteralPath $exe -Destination (Join-Path $packageDir "sona.exe")
foreach ($doc in @("README.md", "THIRD_PARTY_NOTICES.md", "PERFORMANCE.md")) {
    $path = Join-Path $root $doc
    if (Test-Path -LiteralPath $path) {
        Copy-Item -LiteralPath $path -Destination (Join-Path $packageDir $doc)
    }
}
$testDir = Join-Path $packageDir 'scripts'
New-Item -ItemType Directory -Force -Path $testDir | Out-Null
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'compat-test.ps1') -Destination $testDir
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'installer-test.ps1') -Destination $testDir
$buildInfo = @(
    (& rustc -Vv | Out-String),
    "Target: x86_64-pc-windows-msvc; CPU: x86-64; CRT: static",
    "Cargo.lock SHA256: $((Get-FileHash (Join-Path $root 'Cargo.lock')).Hash)",
    "Source commit: $(& git -C $root rev-parse HEAD)",
    "Working tree may contain uncommitted changes; commit/hash source separately for publication.",
    "Windows SDK: $env:WindowsSDKVersion; MSVC: $env:VCToolsVersion"
)
Set-Content -LiteralPath (Join-Path $packageDir 'BUILD-INFO.txt') -Value $buildInfo -Encoding utf8

$licenseDir = Join-Path $packageDir "licenses"
New-Item -ItemType Directory -Force -Path $licenseDir | Out-Null

# Bundled fonts are SIL Open Font License 1.1.  The OFL requires the license
# text to accompany the font software, including embedded copies.
$fontLicenseDir = Join-Path $licenseDir "fonts"
New-Item -ItemType Directory -Force -Path $fontLicenseDir | Out-Null
$fontRoot = Join-Path $root "assets\fonts"
Get-ChildItem -LiteralPath $fontRoot -Recurse -File -Include "OFL*.txt", "OFL.txt" -ErrorAction SilentlyContinue |
    ForEach-Object {
        $relative = $_.FullName.Substring($fontRoot.Length).TrimStart('\', '/')
        $safeName = $relative -replace '[\\/]', '-'
        Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $fontLicenseDir $safeName)
    }

Write-Host "Collecting Rust dependency licenses..."
Push-Location $root
try {
    & (Join-Path $PSScriptRoot "collect-licenses.ps1") -OutDir $packageDir -Target "x86_64-pc-windows-msvc"
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'compat-test.ps1') -Exe (Join-Path $packageDir 'sona.exe') -OutDir (Join-Path $root '.compat/package') -AllowNoAudio
    if ($LASTEXITCODE -ne 0) { throw 'Release compatibility gate failed' }
}
finally { Pop-Location }

$hash = (Get-FileHash -LiteralPath (Join-Path $packageDir "sona.exe") -Algorithm SHA256).Hash
$sums = @(
    "$hash  sona.exe",
    "",
    "SHA-256 of the release executable."
) -join "`r`n"
Set-Content -LiteralPath (Join-Path $packageDir "SHA256SUMS.txt") -Value $sums -Encoding ascii

$size = (Get-Item -LiteralPath (Join-Path $packageDir "sona.exe")).Length
Write-Host ""
Write-Host "Release folder: $packageDir"
Write-Host "Executable:     $size bytes"
Write-Host "SHA-256:        $hash"

if ($Zip) {
    # crates.io archives preserve Unix epoch mtimes, which ZIP cannot encode.
    Get-ChildItem -LiteralPath $packageDir -Recurse -File | ForEach-Object {
        if ($_.LastWriteTime.Year -lt 1980 -or $_.LastWriteTime.Year -gt 2107) {
            $_.LastWriteTime = [datetime]'2000-01-01T00:00:00'
        }
    }
    $zipPath = Join-Path $out "$packageName.zip"
    if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }
    Compress-Archive -Path (Join-Path $packageDir "*") -DestinationPath $zipPath -CompressionLevel Optimal
    Write-Host "Archive:        $zipPath"
}

if ($Installer) {
    if (-not $Iscc) {
        $compiler = Get-Command ISCC.exe -ErrorAction SilentlyContinue
        if ($compiler) { $Iscc = $compiler.Source }
        foreach ($candidate in @(
            (Join-Path $root '.runtime\tools\innosetup\ISCC.exe'),
            (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
            (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'))) {
            if (-not $Iscc -and (Test-Path -LiteralPath $candidate)) { $Iscc = $candidate }
        }
    }
    if (-not $Iscc) { throw 'Install Inno Setup 6.7.4 or supply -Iscc <path-to-ISCC.exe>.' }
    & $Iscc /Q "/DReleaseDir=$packageDir" "/DAppVersion=$version" "/O$out" (Join-Path $PSScriptRoot 'installer.iss')
    if ($LASTEXITCODE -ne 0) { throw 'Installer compilation failed' }
    $setup = Join-Path $out "Sona-$version-win64-setup.exe"
    $setupHash = (Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash
    Set-Content -LiteralPath "$setup.sha256" -Value "$setupHash  $(Split-Path $setup -Leaf)" -Encoding ascii
    Write-Host "Installer:      $setup"
}
