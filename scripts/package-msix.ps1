<#
.SYNOPSIS
  Packages the release desktop and CLI, optionally with an HTTPS App Installer update feed.

.DESCRIPTION
  Signing, in order of preference:
    -PfxPath <file> (or env SKYNET_SIGN_PFX) with the password in env SKYNET_SIGN_PFX_PASSWORD
      - the real code-signing certificate; its subject must equal -Publisher. Timestamped.
    -TestCert - a throwaway self-signed certificate created in memory (never added to a certificate
      store); the .cer is written next to the package so a tester can trust it on purpose.
    neither   - an unsigned package (Windows will not install it; useful to validate the manifest).
  The password is read only from the environment and never printed.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File scripts\package-msix.ps1 -TestCert
#>
[CmdletBinding()]
param(
    [string]$Publisher = "CN=Skynet Dev",
    [string]$PublisherDisplayName = "Skynet contributors",
    [string]$Version = "",
    [string]$OutDir = "target\msix",
    [string]$DeploymentUri,
    [string]$PfxPath = $env:SKYNET_SIGN_PFX,
    [string]$TimestampUrl = "http://timestamp.digicert.com",
    [switch]$TestCert,
    [switch]$NoBuild
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

function Find-SdkTool([string]$Name) {
    $kits = Join-Path ${env:ProgramFiles(x86)} "Windows Kits\10\bin"
    $found = Get-ChildItem -Path $kits -Filter $Name -Recurse -ErrorAction SilentlyContinue |
        Where-Object { $_.DirectoryName -match "\\x64$" } |
        Sort-Object { [version]($_.Directory.Parent.Name -replace "[^0-9.]", "") } -Descending |
        Select-Object -First 1
    if (-not $found) { throw "$Name not found; install the Windows 10/11 SDK (App packaging tools)." }
    return $found.FullName
}

function Get-PackageVersion {
    $text = Get-Content -Raw -Path (Join-Path $Root "Cargo.toml")
    if ($text -notmatch '(?ms)^\[workspace\.package\].*?^version\s*=\s*"(\d+)\.(\d+)\.(\d+)') {
        throw "no [workspace.package] version in Cargo.toml"
    }
    # MSIX versions have four parts; the last one must be 0 for Store submissions.
    return "$($Matches[1]).$($Matches[2]).$($Matches[3]).0"
}

function New-Logo([string]$Path, [int]$Size) {
    Add-Type -AssemblyName System.Drawing
    $bitmap = New-Object System.Drawing.Bitmap $Size, $Size
    $g = [System.Drawing.Graphics]::FromImage($bitmap)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAliasGridFit
    $g.Clear([System.Drawing.Color]::Transparent)
    $brush = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, 37, 99, 235))
    $g.FillEllipse($brush, 0, 0, $Size - 1, $Size - 1)
    $font = New-Object System.Drawing.Font "Segoe UI", ([single]($Size * 0.5)), ([System.Drawing.FontStyle]::Bold), ([System.Drawing.GraphicsUnit]::Pixel)
    $format = New-Object System.Drawing.StringFormat
    $format.Alignment = [System.Drawing.StringAlignment]::Center
    $format.LineAlignment = [System.Drawing.StringAlignment]::Center
    $rect = New-Object System.Drawing.RectangleF 0, 0, $Size, $Size
    $g.DrawString("S", $font, [System.Drawing.Brushes]::White, $rect, $format)
    $bitmap.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bitmap.Dispose(); $brush.Dispose(); $font.Dispose()
}

function New-TestCertificate([string]$Subject, [string]$Dir) {
    # In memory only: nothing is added to the user's or machine's certificate stores.
    $rsa = [System.Security.Cryptography.RSA]::Create(2048)
    $request = New-Object System.Security.Cryptography.X509Certificates.CertificateRequest(
        $Subject, $rsa, [System.Security.Cryptography.HashAlgorithmName]::SHA256,
        [System.Security.Cryptography.RSASignaturePadding]::Pkcs1)
    $eku = New-Object System.Security.Cryptography.OidCollection
    [void]$eku.Add((New-Object System.Security.Cryptography.Oid "1.3.6.1.5.5.7.3.3")) # code signing
    $request.CertificateExtensions.Add(
        (New-Object System.Security.Cryptography.X509Certificates.X509EnhancedKeyUsageExtension $eku, $false))
    $request.CertificateExtensions.Add(
        (New-Object System.Security.Cryptography.X509Certificates.X509BasicConstraintsExtension $false, $false, 0, $true))
    $request.CertificateExtensions.Add(
        (New-Object System.Security.Cryptography.X509Certificates.X509KeyUsageExtension ([System.Security.Cryptography.X509Certificates.X509KeyUsageFlags]::DigitalSignature), $true))
    $now = [DateTimeOffset]::UtcNow
    $cert = $request.CreateSelfSigned($now.AddMinutes(-5), $now.AddDays(30))
    $password = [Guid]::NewGuid().ToString("N")
    $pfx = Join-Path $Dir ("skynet-test-" + [Guid]::NewGuid().ToString("N") + ".pfx")
    [IO.File]::WriteAllBytes((Join-Path $Dir "skynet-test-cert.cer"), $cert.Export([System.Security.Cryptography.X509Certificates.X509ContentType]::Cert))
    [IO.File]::WriteAllBytes($pfx, $cert.Export([System.Security.Cryptography.X509Certificates.X509ContentType]::Pfx, $password))
    return @{ Path = $pfx; Password = $password; Thumbprint = $cert.Thumbprint }
}

function Write-AppInstaller([xml]$Manifest, [uri]$BaseUri, [string]$PackagePath) {
    $identity = $Manifest.Package.Identity
    $file = "Skynet.appinstaller"
    $doc = [xml]@'
<AppInstaller xmlns="http://schemas.microsoft.com/appx/appinstaller/2018">
  <MainPackage />
  <UpdateSettings>
    <OnLaunch HoursBetweenUpdateChecks="0" />
    <AutomaticBackgroundTask />
  </UpdateSettings>
</AppInstaller>
'@
    $doc.DocumentElement.SetAttribute("Uri", [uri]::new($BaseUri, $file).AbsoluteUri)
    $doc.DocumentElement.SetAttribute("Version", $identity.Version)
    # PowerShell unwraps empty XML elements to strings. Select the node explicitly.
    $main = $doc.DocumentElement.FirstChild
    foreach ($key in "Name", "Publisher", "Version", "ProcessorArchitecture") {
        $main.SetAttribute($key, $identity.GetAttribute($key))
    }
    $main.SetAttribute("Uri", [uri]::new($BaseUri, [IO.Path]::GetFileName($PackagePath)).AbsoluteUri)
    $path = Join-Path (Split-Path -Parent $PackagePath) $file
    $doc.Save($path)
    Write-Host "installer: $path"
}

if ($PSBoundParameters.ContainsKey("DeploymentUri")) {
    if (-not [uri]::IsWellFormedUriString($DeploymentUri, [UriKind]::Absolute) -or
        $DeploymentUri -notmatch '^https://[^?#@]+/$') {
        throw "DeploymentUri must be an HTTPS directory ending in / without credentials, query or fragment"
    }
    if ($TestCert -or -not $PfxPath) { throw "DeploymentUri requires a trusted release PFX" }
}
if (-not $Version) { $Version = Get-PackageVersion }
if ($Version -notmatch '^\d+\.\d+\.\d+\.\d+$') { throw "Version must have four numeric parts (got $Version)" }
$makeappx = Find-SdkTool "makeappx.exe"
$signtool = Find-SdkTool "signtool.exe"

if (-not $NoBuild) {
    Write-Host "building desktop and CLI (release)"
    & cargo build --release --locked -p skynet-cli -p skynet-desktop
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
}
$exe = Join-Path $Root "target\release\skynet.exe"
$desktop = Join-Path $Root "target\release\skynet-desktop.exe"
if (-not (Test-Path $desktop)) { throw "missing $desktop; run without -NoBuild" }
if (-not (Test-Path $exe)) { throw "missing $exe; run without -NoBuild" }

$OutDir = Join-Path $Root $OutDir
$stage = Join-Path $OutDir "stage"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force -Path (Join-Path $stage "assets") | Out-Null
Copy-Item $exe $stage
Copy-Item $desktop $stage
Copy-Item (Join-Path $Root "README.md") $stage
Copy-Item (Join-Path $Root "LICENSE") $stage
Copy-Item (Join-Path $Root "crates\skynet-audio\models\LICENSE-silero-vad") $stage
New-Logo (Join-Path $stage "assets\StoreLogo.png") 50
New-Logo (Join-Path $stage "assets\Square150x150Logo.png") 150
New-Logo (Join-Path $stage "assets\Square44x44Logo.png") 44

$manifest = Get-Content -Raw -Path (Join-Path $Root "packaging\msix\AppxManifest.xml.in")
$escape = { param($s) [Security.SecurityElement]::Escape($s) }
$manifest = $manifest.Replace("@PUBLISHER@", (& $escape $Publisher)).
    Replace("@PUBLISHER_DISPLAY_NAME@", (& $escape $PublisherDisplayName)).
    Replace("@VERSION@", $Version)
if ($manifest -match "@[A-Z_]+@") { throw "unfilled manifest field $($Matches[0])" }
[IO.File]::WriteAllText((Join-Path $stage "AppxManifest.xml"), $manifest, (New-Object Text.UTF8Encoding $false))

$package = Join-Path $OutDir "Skynet_${Version}_x64.msix"
& $makeappx pack /o /h SHA256 /d $stage /p $package | Out-Host
if ($LASTEXITCODE -ne 0) { throw "makeappx failed" }

$sign = $null
if ($TestCert) {
    $sign = New-TestCertificate $Publisher $OutDir
    $sign.Timestamp = $false
} elseif ($PfxPath) {
    if (-not $env:SKYNET_SIGN_PFX_PASSWORD) { throw "set SKYNET_SIGN_PFX_PASSWORD for $PfxPath" }
    $sign = @{ Path = $PfxPath; Password = $env:SKYNET_SIGN_PFX_PASSWORD; Timestamp = $true }
}
if ($sign) {
    $signArgs = @("sign", "/fd", "SHA256", "/f", $sign.Path, "/p", $sign.Password)
    if ($sign.Timestamp) { $signArgs += @("/tr", $TimestampUrl, "/td", "SHA256") }
    $signArgs += $package
    try {
        & $signtool @signArgs 2>&1 | ForEach-Object { $_.ToString().Replace($sign.Password, "***") } | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "signtool failed (does the certificate subject equal -Publisher `"$Publisher`"?)" }
    } finally {
        if ($TestCert) { Remove-Item -Force -LiteralPath $sign.Path }
    }
    $sig = Get-AuthenticodeSignature $package
    Write-Host "signed by $($sig.SignerCertificate.Subject) ($($sig.Status))"
    if ($DeploymentUri) {
        if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -eq $sig.SignerCertificate.Issuer) {
            throw "App Installer requires a trusted, CA-issued package signature"
        }
        Write-AppInstaller $manifest $DeploymentUri $package
    }
} else {
    Write-Warning "the package is UNSIGNED; Windows installs only signed MSIX packages"
}
Write-Host "package: $package"
