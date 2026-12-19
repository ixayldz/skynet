[CmdletBinding(DefaultParameterSetName='Sign')]
param(
    [Parameter(Mandatory, ParameterSetName='Sign')]
    [ValidatePattern('^[0-9a-fA-F]{40}$')]
    [string]$Thumbprint,
    [Parameter(Mandatory, ParameterSetName='Check')]
    [switch]$CheckManifest
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = Split-Path -Parent $PSScriptRoot
$bin = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
$sdk = Get-ChildItem "$bin\*\x64\mt.exe" |
    Where-Object { (Test-Path "$($_.DirectoryName)\signtool.exe") } |
    Sort-Object { [version]$_.Directory.Parent.Name } -Descending |
    Select-Object -First 1
if (!$sdk) { throw 'Windows SDK x64 mt.exe and signtool.exe required' }
$sign = Join-Path $sdk.DirectoryName 'signtool.exe'
$manifest = Join-Path $root 'packaging\uiaccess\skynet.manifest'
$release = Join-Path $root 'target\release\skynet.exe'
if (!$CheckManifest) {
    $stageBuild = Join-Path $root "target\uiaccess\build-$([guid]::NewGuid())"
    $release = Join-Path $stageBuild 'release\skynet.exe'
    & cargo build --manifest-path "$root\Cargo.toml" --target-dir $stageBuild --offline --locked --release -p skynet-cli
    if ($LASTEXITCODE) { throw 'Release build failed' }
}

$stage = Join-Path $root "target\uiaccess\$([guid]::NewGuid())"
New-Item -ItemType Directory -Path $stage | Out-Null
$exe = Join-Path $stage 'skynet-uiaccess.exe'
$embedded = Join-Path $stage 'embedded.xml'
try {
    [IO.File]::Copy($release, $exe)
    & $sdk.FullName -nologo -manifest $manifest -validate_manifest "-outputresource:$exe;#1"
    if ($LASTEXITCODE) { throw 'Manifest embedding failed' }
    & $sdk.FullName -nologo "-inputresource:$exe;#1" "-out:$embedded"
    if ($LASTEXITCODE) { throw 'Manifest extraction failed' }
    [xml]$xml = Get-Content -LiteralPath $embedded -Raw
    $levels = $xml.SelectNodes("//*[local-name()='requestedExecutionLevel']")
    if ($levels.Count -ne 1 -or $levels[0].level -cne 'asInvoker' -or $levels[0].uiAccess -cne 'true') {
        throw 'Unexpected execution level'
    }
    if ($CheckManifest) {
        Write-Host 'Verified embedded asInvoker and uiAccess=true'
        return
    }
    & $sign sign /sha1 $Thumbprint /fd SHA256 $exe
    if ($LASTEXITCODE) { throw 'Signing failed' }
    & $sign verify /pa $exe
    if ($LASTEXITCODE) { throw 'Signature verification failed' }
    $signature = Get-AuthenticodeSignature -LiteralPath $exe
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Thumbprint -ne $Thumbprint) {
        throw 'Invalid or unexpected signer'
    }
    $output = Join-Path $stage 'Skynet-UIAccess-signed.exe'
    [IO.File]::Move($exe, $output)
    Write-Host $output
    Write-Host (Get-FileHash -LiteralPath $output -Algorithm SHA256).Hash
} finally {
    [IO.File]::Delete($embedded)
    [IO.File]::Delete($exe)
    if ($CheckManifest) { [IO.Directory]::Delete($stage) }
}
