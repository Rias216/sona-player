function Import-SonaUpdateSigner {
    $bytes = [Convert]::FromBase64String($env:SONA_UPDATE_KEY_PKCS8)
    $signer = [Security.Cryptography.ECDsa]::Create()
    try {
        $read = 0
        $signer.ImportPkcs8PrivateKey($bytes, [ref]$read)
        if ($read -ne $bytes.Length) { throw 'Unexpected data after the PKCS#8 key.' }
        $signer
    } catch {
        $signer.Dispose()
        throw
    } finally {
        [Array]::Clear($bytes, 0, $bytes.Length)
    }
}

function Get-SonaUpdatePublicKey($Signer) {
    $public = $Signer.ExportParameters($false)
    # Windows CNG can omit the curve OID for a key stored with the ECDSA_P256 algorithm.
    $curveOid = $public.Curve.Oid.Value
    $isCngP256 = -not $curveOid -and $Signer -is [Security.Cryptography.ECDsaCng] -and
        $Signer.Key.Algorithm.Algorithm -eq 'ECDSA_P256'
    if (($curveOid -ne '1.2.840.10045.3.1.7' -and -not $isCngP256) -or
        $public.Q.X.Length -ne 32 -or $public.Q.Y.Length -ne 32) {
        throw 'The update signing key must be an ECDSA P-256 key.'
    }
    [byte[]]$point = @(4) + $public.Q.X + $public.Q.Y
    [Convert]::ToBase64String($point)
}

function Write-SonaUpdateManifest($Signer, [Uri]$Feed, [string]$Path, [string]$Version, [string]$ReleaseTag) {
    $asset = Get-Item -LiteralPath $Path
    $assetUrl = [Uri]::new($Feed, $asset.Name)
    $latest = '/releases/latest/download/'
    if ($Feed.Host -eq 'github.com' -and $Feed.AbsolutePath.Contains($latest)) {
        $prefix = $Feed.AbsolutePath.Split([string[]]@($latest), [StringSplitOptions]::None)[0]
        $tag = if ($ReleaseTag) { $ReleaseTag } else { "v$Version" }
        $assetUrl = [Uri]::new($Feed, "$prefix/releases/download/$([Uri]::EscapeDataString($tag))/$($asset.Name)")
    }

    $hash = [Security.Cryptography.SHA256]::Create()
    $stream = $asset.OpenRead()
    try {
        $digest = $hash.ComputeHash($stream)
    } finally {
        $stream.Dispose()
        $hash.Dispose()
    }
    $payload = @{
        version = $Version
        size = $asset.Length
        sha256 = [Convert]::ToBase64String($digest)
        url = $assetUrl.AbsoluteUri
    } | ConvertTo-Json -Compress
    $bytes = [Text.Encoding]::UTF8.GetBytes($payload)
    $signature = $Signer.SignData($bytes, [Security.Cryptography.HashAlgorithmName]::SHA256)
    $manifest = @{
        payload = [Convert]::ToBase64String($bytes)
        signature = [Convert]::ToBase64String($signature)
    } | ConvertTo-Json -Compress
    [IO.File]::WriteAllText((Join-Path $asset.DirectoryName ([IO.Path]::GetFileName($Feed.AbsolutePath))), $manifest)
}
