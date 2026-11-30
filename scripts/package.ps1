#requires -Version 5.1
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$target = 'x86_64-pc-windows-msvc'
$targetDir = Join-Path $root 'target'
$dist = Join-Path $root 'dist'

$compiler = $env:ISCC_PATH
if (-not $compiler) {
    $compiler = (Get-Command ISCC.exe -CommandType Application -ErrorAction SilentlyContinue).Source
}
if (-not $compiler) {
    $candidates = @(
        (Join-Path $targetDir 'packaging-tools\inno\ISCC.exe')
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe')
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe')
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe')
    )
    $compiler = $candidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
}
if (-not $compiler -or -not (Test-Path -LiteralPath $compiler -PathType Leaf)) {
    throw 'Inno Setup 6 compiler not found. Install Inno Setup 6 or set ISCC_PATH to the full path to ISCC.exe.'
}

Push-Location -LiteralPath $root
try {
    Write-Host 'Building Sona (release)...'
    & cargo build --release --locked --target $target --target-dir $targetDir
    if ($LASTEXITCODE -ne 0) { throw 'Cargo release build failed.' }
    $exe = Join-Path $targetDir "$target\release\sona.exe"
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw "Build output not found: $exe" }

    $metadataJson = & cargo metadata --locked --no-deps --format-version 1
    if ($LASTEXITCODE -ne 0) { throw 'Could not read the Sona package version.' }
    $metadata = $metadataJson | ConvertFrom-Json
    $version = ($metadata.packages | Where-Object { $_.name -eq 'sona' }).version
    if (-not $version) { throw 'The Sona package version is missing from Cargo metadata.' }

    $name = "Sona-$version-win64"
    $stage = Join-Path $dist ('.package-' + [Guid]::NewGuid().ToString('N'))
    $payload = Join-Path $stage $name
    New-Item -ItemType Directory -Path $payload -Force | Out-Null
    try {
        Copy-Item -LiteralPath $exe, 'README.md', 'THIRD_PARTY_NOTICES.md' -Destination $payload
        & (Join-Path $PSScriptRoot 'collect-licenses.ps1') -OutDir $payload -Target $target

        $fontRoot = Join-Path $root 'assets\fonts'
        Get-ChildItem -LiteralPath $fontRoot -Recurse -File -Filter 'OFL*.txt' | ForEach-Object {
            $relativePath = $_.FullName.Substring($fontRoot.Length + 1)
            $destination = Join-Path $payload "licenses\fonts\$relativePath"
            New-Item -ItemType Directory -Force -Path (Split-Path -Parent $destination) | Out-Null
            Copy-Item -LiteralPath $_.FullName -Destination $destination
        }

        Write-Host 'Building installer...'
        & $compiler '/Qp' "/DReleaseDir=$payload" "/DAppVersion=$version" "/O$stage" (Join-Path $PSScriptRoot 'installer.iss')
        if ($LASTEXITCODE -ne 0) { throw 'Inno Setup failed.' }

        Write-Host 'Building portable ZIP...'
        & tar.exe -a -cf (Join-Path $stage "$name.zip") -C $payload sona.exe README.md THIRD_PARTY_NOTICES.md licenses
        if ($LASTEXITCODE -ne 0) { throw 'ZIP creation failed.' }

        foreach ($file in @("$name-setup.exe", "$name.zip")) {
            $destination = Join-Path $dist $file
            Move-Item -LiteralPath (Join-Path $stage $file) -Destination $destination -Force
            Write-Host "Built: $destination"
        }
    } finally {
        $resolvedStage = (Resolve-Path -LiteralPath $stage).ProviderPath
        if ($resolvedStage -eq $stage -and (Split-Path -Parent $resolvedStage) -eq $dist) {
            Remove-Item -LiteralPath $resolvedStage -Recurse -Force
        }
    }
} finally {
    Pop-Location
}
