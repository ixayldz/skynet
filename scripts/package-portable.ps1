[CmdletBinding()]
param(
    [ValidatePattern('\A[0-9]+\.[0-9]+\.[0-9]+(?:-[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)*)?\z')]
    [string]$Version = '0.1.0-alpha.2'
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$output = Join-Path $root 'target\portable'
$archive = Join-Path $output "Skynet-$Version-windows-x64.zip"
$files = @(
    'target\release\skynet.exe'
    'target\release\skynet-desktop.exe'
    'target\release\skynet-fixture.exe'
    'LICENSE'
    'crates\skynet-audio\models\LICENSE-silero-vad'
) | ForEach-Object {
    $source = Join-Path $root $_
    if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
        throw "Missing package input: $source"
    }
    $source
}

[void][System.IO.Directory]::CreateDirectory($output)
$baseUrl = "https://github.com/ixayldz/skynet"
foreach ($doc in @('README.md', 'README.en.md')) {
    $source = [IO.File]::ReadAllText((Join-Path $root $doc))
    $source = $source -replace '\]\((?!https?://|#)([^)]+)\)', ('](' + $baseUrl + '/blob/v' + $Version + '/$1)')
    $source = $source.Replace('src="docs/images/', 'src="https://raw.githubusercontent.com/ixayldz/skynet/v' + $Version + '/docs/images/')
    $destination = Join-Path $output $doc
    [IO.File]::WriteAllText($destination, $source, [Text.UTF8Encoding]::new($false))
    $files += $destination
}
$quickStart = Join-Path $output 'BASLANGIC.txt'
@'
Skynet | Windows 10/11 x64 | Taşınabilir ön sürüm

1. ZIP dosyasının tamamını bir klasöre çıkarın.
2. skynet-desktop.exe dosyasını açın. Ayarlar bölümünden modeli ve dili seçin.
   Görev sekmesinde önce deneme modunu kullanın. Onayladıktan sonra
   üç saniye içinde hedef pencereye geçin.
   Pencereyi kapatınca Skynet tepside kalır. Tamamen kapatmak için
   tepsi simgesine sağ tıklayıp Çıkış seçeneğini kullanın.
   Komut satırını tercih ediyorsanız bu klasörde PowerShell açın.

   .\skynet.exe --help
   .\skynet.exe models

3. API anahtarı olmadan denemek için skynet-fixture.exe dosyasını açın.
   PowerShell'e dönün ve şu komutları çalıştırın.

   $hedef = (Get-Process -Name skynet-fixture).MainWindowHandle
   .\skynet.exe uia dump --hwnd $hedef

4. Model seçimi ve API anahtarı ayarları için README.md dosyasına bakın.
   Bulut modelleri deneme modunda bile ekran içeriğini alabilir ve ücretli olabilir.
   Canlı görevleri durdurmak için Esc tuşuna art arda iki kez basın.

skynet-fixture.exe test uygulamasıdır. Normal kullanımda açmanız gerekmez.
'@ | Set-Content -LiteralPath $quickStart -Encoding UTF8

Compress-Archive -LiteralPath ($files + $quickStart) -DestinationPath $archive -Force
$hash = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLowerInvariant()
"$hash  $([System.IO.Path]::GetFileName($archive))" |
    Set-Content -LiteralPath "$archive.sha256" -Encoding ASCII
Write-Output $archive "$archive.sha256"
