# Exercise feed generation with a synthetic identity. No certificate, installer or server is contacted.
$ErrorActionPreference = 'Stop'
$scriptPath = Join-Path $PSScriptRoot 'package-msix.ps1'
$program = [System.Management.Automation.Language.Parser]::ParseFile($scriptPath, [ref]$null, [ref]$null)
$function = $program.Find({
    param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and
        $node.Name -eq 'Write-AppInstaller'
}, $false)
if (-not $function) { throw 'Missing App Installer generator' }
. ([scriptblock]::Create($function.Extent.Text))

$folder = Join-Path (Split-Path $PSScriptRoot) ('target\feed-test-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $folder | Out-Null
$manifest = [xml]'<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"><Identity Name="Skynet.Agent" Publisher="CN=Example &amp; Co" Version="1.2.3.4" ProcessorArchitecture="x64" /></Package>'
$base = 'https://example.invalid/skynet/'
Write-AppInstaller $manifest $base (Join-Path $folder 'Skynet_1.2.3.4_x64.msix')
$xml = [xml](Get-Content -LiteralPath (Join-Path $folder 'Skynet.appinstaller') -Raw)
$root = $xml.DocumentElement
if ($root.LocalName -ne 'AppInstaller' -or $root.NamespaceURI -ne 'http://schemas.microsoft.com/appx/appinstaller/2018' -or
    $root.Uri -ne ($base + 'Skynet.appinstaller') -or $root.Version -ne '1.2.3.4' -or
    $root.MainPackage.Uri -ne ($base + 'Skynet_1.2.3.4_x64.msix') -or
    $root.UpdateSettings.OnLaunch.HoursBetweenUpdateChecks -ne '0' -or
    $null -eq $root.UpdateSettings.AutomaticBackgroundTask) { throw 'Unexpected App Installer settings' }
foreach ($field in 'Name', 'Publisher', 'Version', 'ProcessorArchitecture') {
    if ($root.MainPackage.GetAttribute($field) -cne $manifest.Package.Identity.GetAttribute($field)) {
        throw "Package identity mismatch for $field"
    }
}
foreach ($url in @('http://example.invalid/', 'https://user@example.invalid/', 'https://example.invalid/?v=1/', $base)) {
    try {
        & $scriptPath -NoBuild -TestCert -PfxPath '' -OutDir 'target\feed-test-rejected' -DeploymentUri $url
        throw 'Accepted a prohibited test feed'
    } catch {
        if ($_.Exception.Message -notmatch '^DeploymentUri (must be an HTTPS directory|requires a trusted release PFX)') { throw }
    }
}
Write-Output 'App Installer metadata and rejection checks passed.'
