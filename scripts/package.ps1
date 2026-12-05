#requires -Version 5.1
param(
    [string]$UpdateUrl = $(if ($env:SONA_UPDATE_URL) {
        $env:SONA_UPDATE_URL
    } else {
        'https://github.com/Rias216/sona-player/releases/latest/download/latest.json'
    }),
    [string]$OutDir,
    [switch]$CreateUpdateKey,
    [string]$ReleaseTag
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$target = 'x86_64-pc-windows-msvc'
$targetDir = Join-Path $root 'target'
$dist = Join-Path $root 'dist'
if (-not $UpdateUrl) { $dist = Join-Path $dist 'unsigned' }
if ($OutDir) { $dist = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir) }

$updateKeyName = 'Sona Update Signing'
if ($env:SONA_UPDATE_KEY_NAME) { $updateKeyName = $env:SONA_UPDATE_KEY_NAME }
$updateKey = $null
if ($UpdateUrl) {
    $feed = [Uri]$UpdateUrl
    if (-not $feed.IsAbsoluteUri -or
        ($feed.Scheme -ne 'https' -and ($feed.Scheme -ne 'http' -or $feed.Host -ne '127.0.0.1')) -or
        -not $feed.AbsolutePath.EndsWith('/latest.json') -or $feed.Query -or $feed.Fragment -or $feed.UserInfo) {
        throw 'Use an HTTPS update URL ending in /latest.json. HTTP is supported on 127.0.0.1 for local testing.'
    }

    if ([Security.Cryptography.CngKey]::Exists($updateKeyName)) {
        $updateKey = [Security.Cryptography.CngKey]::Open($updateKeyName)
    } elseif ($CreateUpdateKey) {
        $updateKey = [Security.Cryptography.CngKey]::Create(
            [Security.Cryptography.CngAlgorithm]::ECDsaP256, $updateKeyName
        )
    } else {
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
    )
    $compiler = $candidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
}
if (-not $compiler -or -not (Test-Path -LiteralPath $compiler -PathType Leaf)) {
    throw 'Inno Setup 6 compiler not found. Install Inno Setup 6 or set ISCC_PATH to the full path to ISCC.exe.'
}

Push-Location -LiteralPath $root
$previousUpdateUrl = $env:SONA_UPDATE_URL
$previousPublicKey = $env:SONA_UPDATE_PUBLIC_KEY
try {
    if ($updateKey) {
        $blob = $updateKey.Export([Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob)
        if ($blob.Length -ne 72 -or [Text.Encoding]::ASCII.GetString($blob, 0, 4) -ne 'ECS1') {
            throw 'The update signing key must be an ECDSA P-256 key.'
        }
        # Convert the Windows public key blob to the uncompressed SEC1 point.
        [byte[]]$point = @(4) + $blob[8..71]
        $env:SONA_UPDATE_PUBLIC_KEY = [Convert]::ToBase64String($point)
        $env:SONA_UPDATE_URL = $feed.AbsoluteUri
    } else {
        Remove-Item Env:SONA_UPDATE_URL, Env:SONA_UPDATE_PUBLIC_KEY -ErrorAction SilentlyContinue
    }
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

        $files = @("$name-setup.exe", "$name.zip")
        if ($updateKey) {
            $setup = Get-Item -LiteralPath (Join-Path $stage "$name-setup.exe")
            $hash = [Security.Cryptography.SHA256]::Create()
            $stream = $setup.OpenRead()
            try {
                $digest = $hash.ComputeHash($stream)
            } finally {
                $stream.Dispose()
                $hash.Dispose()
            }
            $assetUrl = [Uri]::new($feed, $setup.Name)
            if ($feed.Host -eq 'github.com' -and $feed.AbsolutePath.EndsWith('/releases/latest/download/latest.json')) {
                $tag = $ReleaseTag
                if (-not $tag) { $tag = "v$version" }
                $assetPath = $feed.AbsolutePath.Replace(
                    '/releases/latest/download/latest.json',
                    "/releases/download/$([Uri]::EscapeDataString($tag))/$($setup.Name)"
                )
                $assetUrl = [Uri]::new($feed, $assetPath)
            }
            $payloadJson = @{
                version = $version
                size = $setup.Length
                sha256 = [Convert]::ToBase64String($digest)
                url = $assetUrl.AbsoluteUri
            } |
                ConvertTo-Json -Compress
            $payloadBytes = [Text.Encoding]::UTF8.GetBytes($payloadJson)
            $signer = [Security.Cryptography.ECDsaCng]::new($updateKey)
            try {
                $signer.HashAlgorithm = [Security.Cryptography.CngAlgorithm]::Sha256
                $manifest = @{
                    payload = [Convert]::ToBase64String($payloadBytes)
                    signature = [Convert]::ToBase64String($signer.SignData($payloadBytes))
                } | ConvertTo-Json -Compress
            } finally {
                $signer.Dispose()
            }
            [IO.File]::WriteAllText((Join-Path $stage 'latest.json'), $manifest)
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
    if ($updateKey) { $updateKey.Dispose() }
    Pop-Location
}
