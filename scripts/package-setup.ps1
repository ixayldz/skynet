[CmdletBinding()]
param(
    [ValidatePattern('\A[0-9]+\.[0-9]+\.[0-9]+(?:-[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)*)?\z')]
    [string]$Version = '0.1.0-alpha.10',
    [ValidatePattern('\A[0-9a-fA-F]{40}\z')]
    [string]$Thumbprint
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$base = Join-Path $root "target\portable\Skynet-$Version-windows-x64"
if ($Thumbprint) {
    $certificate = Get-ChildItem Cert:\CurrentUser\My -CodeSigningCert |
        Where-Object { $_.Thumbprint -eq $Thumbprint -and $_.HasPrivateKey -and
            $_.NotBefore -le (Get-Date) -and $_.NotAfter -gt (Get-Date) } |
        Select-Object -First 1
    if (!$certificate) { throw 'Requested code signing certificate unavailable' }
}
if ((rustc -vV) -notcontains 'host: x86_64-pc-windows-msvc') {
    throw 'Use Windows x64 MSVC Rust'
}
& "$PSScriptRoot\test-portable.ps1" -Version $Version
$stage = "$base-$([guid]::NewGuid())"
[void][IO.Directory]::CreateDirectory($stage)
$files = @()
try {
    $zip = [IO.Compression.ZipFile]::OpenRead("$base.zip")
    try {
        $source = @('&[')
        foreach ($entry in $zip.Entries) {
            $name = $entry.FullName
            if ($name -cnotmatch '\A(?:[A-Za-z0-9.-]+|eval/tasks/(basic|office|bilingual)/[a-z0-9-]+\.toml)\z' -or $name -in '.', '..') {
                throw 'Unsafe entry'
            }
            $id = $files.Count
            $files += "$stage\$id"
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, "$stage\$id")
            $source += ('("' + $name + '", include_bytes!("' + $id + '")),')
        }
        $source += ']'
        [IO.File]::WriteAllLines("$stage\files.rs", [string[]]$source)
    } finally { $zip.Dispose() }
    [IO.File]::Copy("$PSScriptRoot\setup.rs", "$stage\setup.rs")
    $candidate = "$stage\setup.exe"
    $exe = if ($Thumbprint) { "$base-setup-signed.exe" } else { "$base-setup.exe" }
    & rustc --edition=2024 -Dwarnings -Ctarget-feature=+crt-static -Clink-arg=/MANIFEST:EMBED -Cstrip=symbols "$stage\setup.rs" -o $candidate
    if ($LASTEXITCODE) { throw 'Setup build failed' }
    if ($Thumbprint) {
        $null = Set-AuthenticodeSignature -LiteralPath $candidate -Certificate $certificate -HashAlgorithm SHA256
        $verified = Get-AuthenticodeSignature -LiteralPath $candidate
        if ($verified.Status -ne 'Valid' -or $verified.SignerCertificate.Thumbprint -ne $Thumbprint) {
            throw 'Setup signature or signer mismatch'
        }
    }
    $smoke = Start-Process -FilePath $candidate -ArgumentList '--smoke' -WindowStyle Hidden -PassThru -Wait
    if ($smoke.ExitCode) { throw "Setup smoke failed ($($smoke.ExitCode))" }
    [IO.File]::Copy($candidate, $exe, $true)
    $hash = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $([IO.Path]::GetFileName($exe))" | Set-Content -LiteralPath "$exe.sha256" -Encoding ASCII
    Write-Output 'Setup install, upgrade, collision and uninstall verified.' $exe "$exe.sha256"
} finally {
    foreach ($file in $files + @("$stage\files.rs", "$stage\setup.rs", "$stage\setup.exe", "$stage\setup.pdb")) { [IO.File]::Delete($file) }
    [IO.Directory]::Delete($stage)
}
