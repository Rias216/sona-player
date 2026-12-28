#requires -Version 5.1
param(
    [string]$UpdateUrl = $(if ($env:SONA_UPDATE_URL) {
        $env:SONA_UPDATE_URL
    } else {
        'https://github.com/Rias216/sona-player/releases/latest/download/latest.json'
    }),
    [string]$OutDir,
    [switch]$CreateUpdateKey,
    [switch]$InstallCompiler,
    [string]$ReleaseTag
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'update-manifest.ps1')
$root = Split-Path -Parent $PSScriptRoot
$target = 'x86_64-pc-windows-msvc'
$targetDir = Join-Path $root 'target'
$dist = Join-Path $root 'dist'
if (-not $UpdateUrl) { $dist = Join-Path $dist 'unsigned' }
if ($OutDir) { $dist = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir) }

$updateKeyName = 'Sona Update Signing'
if ($env:SONA_UPDATE_KEY_NAME) { $updateKeyName = $env:SONA_UPDATE_KEY_NAME }
$updateKey = $null
$updateSigner = $null
if ($UpdateUrl) {
    $feed = [Uri]$UpdateUrl
    if (-not $feed.IsAbsoluteUri -or
        ($feed.Scheme -ne 'https' -and ($feed.Scheme -ne 'http' -or $feed.Host -ne '127.0.0.1')) -or
        -not $feed.AbsolutePath.EndsWith('/latest.json') -or $feed.Query -or $feed.Fragment -or $feed.UserInfo) {
        throw 'Use an HTTPS update URL ending in /latest.json. HTTP is supported on 127.0.0.1 for local testing.'
    }

    if ($env:SONA_UPDATE_KEY_PKCS8) {
        $updateSigner = Import-SonaUpdateSigner
    } elseif ([Security.Cryptography.CngKey]::Exists($updateKeyName)) {
        $updateKey = [Security.Cryptography.CngKey]::Open($updateKeyName)
    } elseif ($CreateUpdateKey) {
        $updateKey = [Security.Cryptography.CngKey]::Create(
            [Security.Cryptography.CngAlgorithm]::ECDsaP256, $updateKeyName
        )
    } elseif ($feed.AbsoluteUri -cne 'https://github.com/Rias216/sona-player/releases/latest/download/latest.json') {
        throw "Update signing key '$updateKeyName' is missing. Run once with -CreateUpdateKey on the release machine."
    }
}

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
        foreach ($uninstall in @(
            'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall',
            'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall',
            'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall'
        )) {
            $installed = Get-ItemPropertyValue -LiteralPath "$uninstall\Inno Setup 6_is1" -Name InstallLocation -ErrorAction SilentlyContinue
            if ($installed) { Join-Path $installed 'ISCC.exe' }
        }
    )
    $compiler = $candidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
}
if (-not $compiler -and $InstallCompiler -and (Get-Command winget.exe -ErrorAction SilentlyContinue)) {
    Write-Host 'Installing Inno Setup 6.7.1 for the current user...'
    & winget.exe install --exact --id JRSoftware.InnoSetup --version 6.7.1 --source winget --scope user --force --location (Join-Path $targetDir 'packaging-tools\inno') --silent --accept-source-agreements --accept-package-agreements
    if ($LASTEXITCODE -ne 0) { throw "WinGet could not install Inno Setup (exit $LASTEXITCODE). Install Inno Setup 6 or set ISCC_PATH." }
    $compiler = $candidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
}
if (-not $compiler -or -not (Test-Path -LiteralPath $compiler -PathType Leaf)) {
    throw 'Inno Setup 6 compiler not found. Install Inno Setup 6 or set ISCC_PATH to the full path to ISCC.exe.'
}

Push-Location -LiteralPath $root
$previousUpdateUrl = $env:SONA_UPDATE_URL
$previousPublicKey = $env:SONA_UPDATE_PUBLIC_KEY
$previousReleaseVersion = $env:SONA_RELEASE_VERSION
try {
    $metadataJson = & cargo metadata --locked --no-deps --format-version 1
    if ($LASTEXITCODE -ne 0) { throw 'Could not read the Sona package version.' }
    $package = ($metadataJson | ConvertFrom-Json).packages | Where-Object name -eq 'sona'
    $version = $package.version
    if (-not $version) { throw 'The Sona package version is missing from Cargo metadata.' }
    $releaseVersion = $package.metadata.'release-version'
    if (-not $releaseVersion) { $releaseVersion = $version }
    if (-not $ReleaseTag) { $ReleaseTag = "v$releaseVersion" }
    $env:SONA_RELEASE_VERSION = $releaseVersion

    if ($updateKey) {
        $updateSigner = [Security.Cryptography.ECDsaCng]::new($updateKey)
    }
    if ($updateSigner) {
        $env:SONA_UPDATE_PUBLIC_KEY = Get-SonaUpdatePublicKey $updateSigner
    } else {
        Remove-Item Env:SONA_UPDATE_PUBLIC_KEY -ErrorAction SilentlyContinue
    }
    $env:SONA_UPDATE_URL = if ($feed) { $feed.AbsoluteUri } else { $null }
    Write-Host 'Building Sona (release)...'
    & cargo build --release --locked --target $target --target-dir $targetDir
    if ($LASTEXITCODE -ne 0) { throw 'Cargo release build failed.' }
    $exe = Join-Path $targetDir "$target\release\sona.exe"
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw "Build output not found: $exe" }

    $name = "Sona-$releaseVersion-win64"
    $stage = Join-Path $dist ('.package-' + [Guid]::NewGuid().ToString('N'))
    $payload = Join-Path $stage $name
    New-Item -ItemType Directory -Path $payload -Force | Out-Null
    try {
        Copy-Item -LiteralPath $exe, 'README.md', 'THIRD_PARTY_NOTICES.md' -Destination $payload
        & (Join-Path $PSScriptRoot 'collect-licenses.ps1') -OutDir $payload -Target $target

        Write-Host 'Building installer...'
        & $compiler '/Qp' "/DReleaseDir=$payload" "/DAppVersion=$version" "/DAppDisplayVersion=$releaseVersion" "/O$stage" (Join-Path $PSScriptRoot 'installer.iss')
        if ($LASTEXITCODE -ne 0) { throw 'Inno Setup failed.' }

        Write-Host 'Building portable ZIP...'
        & tar.exe -a -cf (Join-Path $stage "$name.zip") -C $payload sona.exe README.md THIRD_PARTY_NOTICES.md licenses
        if ($LASTEXITCODE -ne 0) { throw 'ZIP creation failed.' }

        $files = @("$name-setup.exe", "$name.zip")
        if ($updateSigner) {
            Write-SonaUpdateManifest $updateSigner $feed (Join-Path $stage "$name-setup.exe") $version $ReleaseTag
            $files += 'latest.json'
        }
        foreach ($file in $files) {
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
    $env:SONA_UPDATE_URL = $previousUpdateUrl
    $env:SONA_UPDATE_PUBLIC_KEY = $previousPublicKey
    $env:SONA_RELEASE_VERSION = $previousReleaseVersion
    if ($updateSigner) { $updateSigner.Dispose() }
    if ($updateKey) { $updateKey.Dispose() }
    Pop-Location
}
