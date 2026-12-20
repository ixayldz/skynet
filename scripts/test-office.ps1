# Manual read-only smoke test. Use a disposable Windows desktop with Office already activated.
param([Parameter(Mandatory)][ValidateSet('Word','Excel')][string]$App)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$word = $App -eq 'Word'
$name = if ($word) { 'winword' } else { 'excel' }
$case = if ($word) { 'word_document' } else { 'excel_sheet' }
if (Get-Process -Name $name -ErrorAction SilentlyContinue) { throw "Close existing $App sessions first" }
$exe = (Get-ItemProperty "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\$name.exe").'(default)'
$id = [guid]::NewGuid().ToString('N')
$folder = Join-Path $root "target\office-$id"
New-Item -ItemType Directory -Path $folder | Out-Null
$stem = "skynet-$id"
$ext = if ($word) { 'docx' } else { 'xlsx' }
$file = Join-Path $folder "$stem.$ext"
Add-Type -AssemblyName System.IO.Compression.FileSystem
function Write-FixturePart($Package, [string]$Path, [string]$Xml) {
    $writer = [IO.StreamWriter]::new($Package.CreateEntry($Path).Open(), [Text.UTF8Encoding]::new($false))
    try { $writer.Write($Xml) } finally { $writer.Dispose() }
}
# Only literal local content. No embedded objects, macros, external relationships or templates.
$zip = [IO.Compression.ZipFile]::Open($file, 'Create')
try {
    $rel = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships'
    $rels = 'http://schemas.openxmlformats.org/package/2006/relationships'
    $types = 'http://schemas.openxmlformats.org/package/2006/content-types'
    $mime = 'application/vnd.openxmlformats-officedocument'
    if ($word) {
        $main = 'word/document.xml'
        $parts = "<Override PartName='/word/document.xml' ContentType='$mime.wordprocessingml.document.main+xml'/>"
        Write-FixturePart $zip $main "<w:document xmlns:w='http://schemas.openxmlformats.org/wordprocessingml/2006/main'><w:body><w:p><w:r><w:t>Fixture</w:t></w:r></w:p><w:sectPr/></w:body></w:document>"
    } else {
        $main = 'xl/workbook.xml'
        $sheet = 'http://schemas.openxmlformats.org/spreadsheetml/2006/main'
        $parts = "<Override PartName='/xl/workbook.xml' ContentType='$mime.spreadsheetml.sheet.main+xml'/><Override PartName='/xl/worksheets/sheet1.xml' ContentType='$mime.spreadsheetml.worksheet+xml'/>"
        Write-FixturePart $zip $main "<workbook xmlns='$sheet' xmlns:r='$rel'><sheets><sheet name='FixtureSheet' sheetId='1' r:id='rId1'/></sheets></workbook>"
        Write-FixturePart $zip 'xl/_rels/workbook.xml.rels' "<Relationships xmlns='$rels'><Relationship Id='rId1' Type='$rel/worksheet' Target='worksheets/sheet1.xml'/></Relationships>"
        Write-FixturePart $zip 'xl/worksheets/sheet1.xml' "<worksheet xmlns='$sheet'><sheetData><row r='1'><c r='A1' t='inlineStr'><is><t>Fixture</t></is></c></row></sheetData></worksheet>"
    }
    Write-FixturePart $zip '[Content_Types].xml' "<Types xmlns='$types'><Default Extension='rels' ContentType='application/vnd.openxmlformats-package.relationships+xml'/><Default Extension='xml' ContentType='application/xml'/>$parts</Types>"
    Write-FixturePart $zip '_rels/.rels' "<Relationships xmlns='$rels'><Relationship Id='rId1' Type='$rel/officeDocument' Target='$main'/></Relationships>"
} finally { $zip.Dispose() }

$flags = if ($word) { '/n /a /m /q' } else { '/x /safe /r' }
$child = Start-Process -FilePath $exe -ArgumentList "$flags `"$file`"" -PassThru -WindowStyle Maximized
$savedId = $env:SKYNET_OFFICE_ID
$savedHwnd = $env:SKYNET_OFFICE_HWND
try {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        if ($child.WaitForExit(150)) { throw 'Office redirected or exited' }
        $child.Refresh()
        if ($clock.Elapsed.TotalSeconds -gt 30) { throw 'Office fixture was not ready' }
    } until ($child.MainWindowTitle.Contains($stem) -and $child.MainWindowHandle -ne 0)
    $env:SKYNET_OFFICE_ID = $id
    $env:SKYNET_OFFICE_HWND = $child.MainWindowHandle.ToInt64().ToString()
    Push-Location $root
    try {
        cargo test --offline --locked --workspace --test office_acceptance $case -- --ignored --exact
        if ($LASTEXITCODE) { throw "$App acceptance failed" }
        # Exercise the CLI gate with the same disposable window. Never enable Drive.
        $op = if ($word) { 'word-find' } else { 'excel-goto' }
        $keys = if ($word) { 'ctrl+f' } else { 'ctrl+g' }
        $child.Refresh()
        if ($child.HasExited -or -not $child.MainWindowTitle.Contains($stem) -or
            $child.MainWindowHandle.ToInt64().ToString() -ne $env:SKYNET_OFFICE_HWND) {
            throw 'Fixture changed before shortcut simulation'
        }
        $start = [Diagnostics.ProcessStartInfo]::new((Join-Path $root 'target\debug\skynet.exe'), "office $op")
        $start.UseShellExecute = $false
        $start.CreateNoWindow = $true
        $start.RedirectStandardOutput = $true
        $start.RedirectStandardInput = $true
        $start.EnvironmentVariables['SKYNET_HOME'] = $folder
        $cli = [Diagnostics.Process]::Start($start)
        $cli.StandardInput.Close()
        $result = $cli.StandardOutput.ReadToEnd()
        $cli.WaitForExit()
        if ($cli.ExitCode -ne 0 -or $result.Trim() -ne "simulated (dry run): keys $keys") {
            throw "$op simulation failed. Keep the disposable window in front."
        }
        Write-Host "$op dry run passed."
    } finally { Pop-Location }
} finally {
    $env:SKYNET_OFFICE_ID = $savedId
    $env:SKYNET_OFFICE_HWND = $savedHwnd
    $child.Refresh()
    if (-not $child.HasExited -and $child.MainWindowTitle.Contains($stem)) {
        [void]$child.CloseMainWindow()
    }
}
