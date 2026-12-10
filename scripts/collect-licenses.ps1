#requires -Version 5.1
<#
.SYNOPSIS
    Collect license files for the Rust crates linked into a Sona release.

.DESCRIPTION
    Uses `cargo metadata` and `cargo tree` to find the packages in the target
    build graph, copies each package's license/notice files into
    <OutDir>\licenses\<name>-<version>\, and writes <OutDir>\licenses\INDEX.md.

    This is a best-effort compliance aid.  Some crates declare an SPDX license
    without shipping the license text in the published package; those entries
    are marked in INDEX.md.
#>
[CmdletBinding()]
param(
    [string]$OutDir,
    [string]$Target = "x86_64-pc-windows-msvc",
    [string]$Cargo = "cargo"
)

$ErrorActionPreference = "Stop"
$root = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
if (-not $OutDir) { $OutDir = Join-Path $root 'dist' }
$out = [System.IO.Path]::GetFullPath($OutDir)
$licenseRoot = Join-Path $out "licenses"
New-Item -ItemType Directory -Force -Path $licenseRoot | Out-Null

Write-Host "Reading cargo metadata..."
$metadataJson = & $Cargo metadata --locked --offline --manifest-path (Join-Path $root 'Cargo.toml') --format-version 1 --filter-platform $Target
if ($LASTEXITCODE -ne 0) {
    throw "cargo metadata failed"
}
$metadata = $metadataJson | ConvertFrom-Json
$byKey = @{}
foreach ($package in $metadata.packages) {
    $byKey["$($package.name)@$($package.version)"] = $package
}

Write-Host "Reading cargo tree for $Target..."
$treeLines = & $Cargo tree --locked --offline --manifest-path (Join-Path $root 'Cargo.toml') --target $Target --edges normal,build --prefix none --format "{p}"
if ($LASTEXITCODE -ne 0) {
    throw "cargo tree failed"
}

$specs = New-Object System.Collections.Generic.HashSet[string]
foreach ($line in $treeLines) {
    $trimmed = $line.Trim()
    if (-not $trimmed) { continue }
    $trimmed = $trimmed -replace '\s+\(\*\)$', ''
    if ($trimmed -match '^(?<name>[^\s]+) v(?<version>[^\s]+)(?:\s+\((?<path>.+)\))?$') {
        $specs.Add("$($Matches['name'])@$($Matches['version'])") | Out-Null
    }
}

$index = New-Object System.Collections.Generic.List[string]
$index.Add("# Third-party license files") | Out-Null
$index.Add("") | Out-Null
$index.Add("Generated from Cargo.lock for target ``$Target``. Each directory contains the license and notice files shipped by that crate. Crates marked *no license file* declare an SPDX license but do not include the text in the published package; see https://spdx.org/licenses/ for the canonical text.") | Out-Null
$index.Add("") | Out-Null
$index.Add("| Package | Version | License | License files |") | Out-Null
$index.Add("| --- | --- | --- | --- |") | Out-Null

$count = 0
foreach ($spec in ($specs | Sort-Object)) {
    $package = $byKey[$spec]
    if (-not $package) { continue }
    $name = $package.name
    $version = $package.version
    $dirName = "$name-$version"
    $dest = Join-Path $licenseRoot $dirName
    New-Item -ItemType Directory -Force -Path $dest | Out-Null

    $sourceDir = Split-Path $package.manifest_path -Parent
    $patterns = @("LICENSE*", "LICENCE*", "COPYING*", "NOTICE*", "UNLICENSE*", "OFL*")
    $copied = New-Object System.Collections.Generic.List[string]
    foreach ($pattern in $patterns) {
        foreach ($file in (Get-ChildItem -LiteralPath $sourceDir -File -Filter $pattern -ErrorAction SilentlyContinue)) {
            $target = Join-Path $dest $file.Name
            if (-not (Test-Path -LiteralPath $target)) {
                Copy-Item -LiteralPath $file.FullName -Destination $target
                $copied.Add($file.Name) | Out-Null
            }
        }
    }
    if ($package.license_file) {
        $file = Join-Path $sourceDir $package.license_file
        if (Test-Path -LiteralPath $file) {
            $target = Join-Path $dest (Split-Path $file -Leaf)
            if (-not (Test-Path -LiteralPath $target)) {
                Copy-Item -LiteralPath $file -Destination $target
                $copied.Add((Split-Path $file -Leaf)) | Out-Null
            }
        }
    }

    if ($copied.Count -eq 0) {
        $text = @(
            "Package: $name $version",
            "SPDX-License-Identifier: $($package.license)",
            "Repository: $($package.repository)",
            "",
            "The published crate does not include a standalone license file.",
            "See https://spdx.org/licenses/ for the license text."
        ) -join "`r`n"
        Set-Content -LiteralPath (Join-Path $dest "LICENSE-METADATA.txt") -Value $text -Encoding utf8
        $copied.Add("no license file; metadata only") | Out-Null
    }

    $license = if ($package.license) { $package.license } else { "(not declared)" }
    $files = $copied -join ", "
    $index.Add("| $name | $version | $license | $files |") | Out-Null
    $count++
}

Set-Content -LiteralPath (Join-Path $licenseRoot "INDEX.md") -Value ($index -join "`r`n") -Encoding utf8
Write-Host "Collected licenses for $count packages into $licenseRoot"

$fontRoot = Join-Path $root 'assets/fonts'
Get-ChildItem -LiteralPath $fontRoot -Recurse -File -Filter 'OFL*.txt' | ForEach-Object {
    $relativePath = $_.FullName.Substring($fontRoot.Length + 1)
    $destination = Join-Path (Join-Path $licenseRoot 'fonts') $relativePath
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $destination) | Out-Null
    Copy-Item -LiteralPath $_.FullName -Destination $destination
}
