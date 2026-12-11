#requires -Version 7.3
param(
    [ValidateSet('x86_64-apple-darwin', 'aarch64-apple-darwin')]
    [string]$Target = $(if ([Runtime.InteropServices.RuntimeInformation]::ProcessArchitecture -eq 'Arm64') {
        'aarch64-apple-darwin'
    } else { 'x86_64-apple-darwin' }),
    [string]$OutDir,
    [string]$ReleaseTag
)

$ErrorActionPreference = 'Stop'
if (-not $IsMacOS) { throw 'macOS packaging requires a Mac with Xcode.' }
$PSNativeCommandUseErrorActionPreference = $true
. (Join-Path $PSScriptRoot 'update-manifest.ps1')
$root = Split-Path -Parent $PSScriptRoot
$targetDir = Join-Path $root 'target'
if (-not $OutDir) { $OutDir = Join-Path $root 'dist' }
$dist = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
$arch = if ($Target -eq 'aarch64-apple-darwin') { 'arm64' } else { 'x86_64' }
$previousUrl = $env:SONA_UPDATE_URL
$previousPublicKey = $env:SONA_UPDATE_PUBLIC_KEY
$previousReleaseVersion = $env:SONA_RELEASE_VERSION
$signer = $null
$stage = $null

Push-Location -LiteralPath $root
try {
    $metadata = & cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
    $package = $metadata.packages | Where-Object name -eq 'sona'
    $version = $package.version
    if ($version -notmatch '^\d+\.\d+\.\d+$') { throw 'Expected a numeric Sona version in Cargo.toml.' }
    $releaseVersion = $package.metadata.'release-version'
    if (-not $releaseVersion) { $releaseVersion = $version }
    if (-not $ReleaseTag) { $ReleaseTag = "v$releaseVersion" }
    $env:SONA_RELEASE_VERSION = $releaseVersion

    $repository = if ($env:GITHUB_REPOSITORY) { $env:GITHUB_REPOSITORY } else { 'Rias216/sona-player' }
    $env:SONA_UPDATE_URL = $null
    if ($env:SONA_UPDATE_KEY_PKCS8 -or $repository -eq 'Rias216/sona-player') {
        $feed = [Uri]"https://github.com/$repository/releases/latest/download/latest-macos-$arch.json"
        $env:SONA_UPDATE_URL = $feed.AbsoluteUri
    }
    if ($env:SONA_UPDATE_KEY_PKCS8) {
        $signer = Import-SonaUpdateSigner
        $env:SONA_UPDATE_PUBLIC_KEY = Get-SonaUpdatePublicKey $signer
    } else {
        Remove-Item Env:SONA_UPDATE_PUBLIC_KEY -ErrorAction SilentlyContinue
    }

    & cargo build --release --locked --target $Target --target-dir $targetDir
    $name = "Sona-$releaseVersion-macos-$arch"
    $stage = Join-Path $dist ('.package-' + [Guid]::NewGuid().ToString('N'))
    $payload = Join-Path $stage 'image'
    $app = Join-Path $payload 'Sona.app'
    $contents = Join-Path $app 'Contents'
    $executables = Join-Path $contents 'MacOS'
    $resources = Join-Path $contents 'Resources'
    New-Item -ItemType Directory -Path $executables, $resources -Force | Out-Null
    $binary = Join-Path $executables 'sona'
    Copy-Item -LiteralPath (Join-Path $targetDir "$Target/release/sona") -Destination $binary
    & chmod 755 $binary
    if ((& lipo -archs $binary).Trim() -ne $arch) { throw "Expected a native $arch executable." }
    Copy-Item -LiteralPath 'README.md', 'THIRD_PARTY_NOTICES.md' -Destination $resources
    & (Join-Path $PSScriptRoot 'collect-licenses.ps1') -OutDir $resources -Target $Target

    # The existing Windows icon includes the Sona artwork as a 256px PNG.
    $ico = [IO.File]::ReadAllBytes((Join-Path $root 'assets/sona.ico'))
    $entry = 6
    while ($entry -lt 6 + 16 * [BitConverter]::ToUInt16($ico, 4) -and ($ico[$entry] -ne 0 -or $ico[$entry + 1] -ne 0)) {
        $entry += 16
    }
    $pngLength = [BitConverter]::ToUInt32($ico, $entry + 8)
    $pngStart = [BitConverter]::ToUInt32($ico, $entry + 12)
    if ($ico[$pngStart] -ne 137) { throw 'The 256px Sona icon must be PNG data.' }
    $png = Join-Path $stage 'sona.png'
    [IO.File]::WriteAllBytes($png, $ico[$pngStart..($pngStart + $pngLength - 1)])
    $iconset = Join-Path $stage 'Sona.iconset'
    New-Item -ItemType Directory -Path $iconset | Out-Null
    foreach ($size in 16, 32, 128, 256, 512) {
        $icon = Join-Path $iconset "icon_${size}x${size}"
        & sips -z $size $size $png --out "$icon.png" | Out-Null
        & sips -z (2 * $size) (2 * $size) $png --out "${icon}@2x.png" | Out-Null
    }
    & iconutil -c icns -o (Join-Path $resources 'Sona.icns') $iconset

    $plist = Join-Path $contents 'Info.plist'
    @"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleDisplayName</key><string>Sona</string>
    <key>CFBundleExecutable</key><string>sona</string>
    <key>CFBundleIconFile</key><string>Sona.icns</string>
    <key>CFBundleIdentifier</key><string>app.sona.player</string>
    <key>CFBundleName</key><string>Sona</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>13.0</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSAppTransportSecurity</key>
    <dict>
        <key>NSAllowsLocalNetworking</key><true/>
        <key>NSExceptionDomains</key>
        <dict>
            <key>127.0.0.1</key>
            <dict><key>NSExceptionAllowsInsecureHTTPLoads</key><true/></dict>
        </dict>
    </dict>
</dict>
</plist>
"@ | Set-Content -LiteralPath $plist -Encoding utf8
    & plutil -lint $plist

    if ($env:SONA_MACOS_SIGN_IDENTITY) {
        if (-not $env:SONA_MACOS_NOTARY_PROFILE) { throw 'A signing identity requires a notarytool profile.' }
        & codesign --force --options runtime --timestamp --sign $env:SONA_MACOS_SIGN_IDENTITY $app
    } else {
        & codesign --force --sign - $app
    }
    & codesign --verify --strict $app
    & ln -s /Applications (Join-Path $payload 'Applications')

    $dmg = Join-Path $stage "$name.dmg"
    & hdiutil create -quiet -volname 'Sona' -srcfolder $payload -format UDZO $dmg
    if ($env:SONA_MACOS_SIGN_IDENTITY) {
        & codesign --timestamp --sign $env:SONA_MACOS_SIGN_IDENTITY $dmg
        $notary = @('--keychain-profile', $env:SONA_MACOS_NOTARY_PROFILE)
        if ($env:SONA_MACOS_NOTARY_KEYCHAIN) { $notary += @('--keychain', $env:SONA_MACOS_NOTARY_KEYCHAIN) }
        & xcrun notarytool submit $dmg @notary --wait --timeout 20m
        & xcrun stapler staple $dmg
        & xcrun stapler validate $dmg
    }
    & hdiutil verify -quiet $dmg
    if ($signer) {
        Write-SonaUpdateManifest $signer $feed $dmg $version $ReleaseTag
        Move-Item -LiteralPath (Join-Path $stage "latest-macos-$arch.json") -Destination $dist -Force
    }
    Move-Item -LiteralPath $dmg -Destination $dist -Force
    Write-Host "Built: $(Join-Path $dist "$name.dmg")"
} finally {
    if ($stage -and (Test-Path -LiteralPath $stage -PathType Container)) {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
    $env:SONA_UPDATE_URL = $previousUrl
    $env:SONA_UPDATE_PUBLIC_KEY = $previousPublicKey
    $env:SONA_RELEASE_VERSION = $previousReleaseVersion
    if ($signer) { $signer.Dispose() }
    Pop-Location
}
