# Manual QA with installed Office. COM produces reference files, never agent actions.
# Use a disposable Windows session. Only the browser observation is performed by Skynet.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$cli = Join-Path $root 'target\release\skynet.exe'
$scorer = Join-Path $PSScriptRoot 'test-workflow.ps1'
if (-not (Test-Path -LiteralPath $cli -PathType Leaf)) { throw 'Build the release CLI first' }
if (Get-Process -Name WINWORD,EXCEL -ErrorAction SilentlyContinue) {
    throw 'Close Office before starting a disposable application trial'
}
$browser = @(
    (Join-Path $env:ProgramFiles 'Google\Chrome\Application\chrome.exe')
    (Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Microsoft\Edge\Application\msedge.exe')
) | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
if (-not $browser) { throw 'No installed browser' }
$prepared = @(& $scorer -Action Prepare)
if ($prepared.Count -ne 2 -or $prepared[0] -cnotmatch '^Run ID ([a-f0-9]{32})$') {
    throw 'Invalid trial identity'
}
$id = $Matches[1]
$folder = Join-Path $root "target\office-flow-$id"
if ($prepared[1] -ne $folder) { throw 'Invalid trial directory' }
$page = Join-Path $folder 'orders.html'
$code = $id.Substring(8,6)
$title = "Skynet $code"
$appName = [IO.Path]::GetFileName($browser)
$homeDir = Join-Path $folder 'profile'
[void](New-Item -ItemType Directory -Path $homeDir)
[IO.File]::WriteAllText((Join-Path $homeDir 'skynet.toml'),
    "[perception]" + [Environment]::NewLine + "private_mode = true" + [Environment]::NewLine +
    "private_app = '$appName'")

function Read-TrialAmounts {
    $profileDir = Join-Path $folder 'browser'
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $browser
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.Arguments = @(
        ('--user-data-dir="' + $profileDir + '"')
        '--no-first-run --no-default-browser-check --disable-background-networking'
        '--disable-background-mode --disable-component-update --disable-sync --disable-extensions'
        '--disable-default-apps --disable-quic --host-resolver-rules="MAP * ~NOTFOUND"'
        '--proxy-server=http://127.0.0.1:1 --force-renderer-accessibility=complete --window-size=1000,750'
        ('--app="' + ([uri]$page).AbsoluteUri + '"')
    ) -join ' '
    $child = [Diagnostics.Process]::Start($start)
    try {
        $limit = [DateTime]::UtcNow.AddSeconds(30)
        do {
            if ($child.WaitForExit(100)) { throw 'Browser redirected or exited' }
            $child.Refresh()
            if ([DateTime]::UtcNow -gt $limit) { throw 'Browser did not expose the local fixture' }
        } until ($child.MainWindowTitle.Contains($title) -and $child.MainWindowHandle -ne 0)
        $hwnd = $child.MainWindowHandle.ToInt64()
        $probe = [Diagnostics.ProcessStartInfo]::new($cli, "uia dump --json --hwnd $hwnd")
        $probe.UseShellExecute = $false
        $probe.CreateNoWindow = $true
        $probe.RedirectStandardOutput = $true
        $probe.StandardOutputEncoding = [Text.Encoding]::UTF8
        $probe.EnvironmentVariables['SKYNET_HOME'] = $homeDir
        # Chromium can expose a partial tree immediately after its first title update.
        # Retry observations only. A changed window or duplicate rows must never be accepted.
        foreach ($attempt in 1..3) {
            $reader = [Diagnostics.Process]::Start($probe)
            $json = $reader.StandardOutput.ReadToEndAsync()
            if (-not $reader.WaitForExit(20000)) { $reader.Kill(); throw 'UIA observation timeout' }
            if ($reader.ExitCode -ne 0) { throw 'UIA observation failed' }
            $tree = ConvertFrom-Json -InputObject $json.Result
            $child.Refresh()
            if ($child.HasExited -or $child.MainWindowHandle.ToInt64() -ne $hwnd -or
                $tree.pid -ne $child.Id -or $tree.hwnd -ne $hwnd -or $tree.process_name -ne $appName -or
                -not $tree.window_title.Contains($title)) { throw 'Browser identity changed' }
            $inside = $false
            $names = @(
                foreach ($node in $tree.nodes) {
                    if ($inside -and $node.depth -le $depth) { $inside = $false }
                    if ($node.control_type -eq 'document' -and $node.name -eq $title -and -not $node.offscreen) {
                        $inside = $true
                        $depth = $node.depth
                    }
                    if ($inside -and -not $node.is_password -and -not $node.offscreen -and
                        $node.control_type -eq 'dataitem' -and $node.name -cmatch '^(A|B|[1-9][0-9]{2,3})$') {
                        $node.name
                    }
                }
            )
            if (($names -join ',') -cmatch '^A,([1-9][0-9]{2}),B,([1-9][0-9]{3})$') {
                return @([int]$Matches[1], [int]$Matches[2])
            }
            if ($names.Count -ge 4) { break }
        }
        $roles = $tree.nodes | Group-Object control_type | ForEach-Object { "$($_.Name)=$($_.Count)" }
        throw "Order table is missing or ambiguous. Available UIA roles $($roles -join ', ')"
    } finally {
        if (-not $child.HasExited) {
            [void]$child.CloseMainWindow()
            if (-not $child.WaitForExit(5000)) { $child.Kill() }
        }
    }
}

function Test-IncompleteTrial {
    try { $null = & $scorer -Action Verify -RunId $id } catch {
        if ($_.Exception.Message -eq 'Source, CSV or memo verification failed') { return }
        throw
    }
    throw 'Scorer accepted an incomplete trial'
}

function Wait-TrialOfficeExit([string]$ProcessName) {
    # Release transient Range/Content wrappers before starting the next trial. Never
    # stop an Office process by name, including one opened by the user during the test.
    [GC]::Collect()
    [GC]::WaitForPendingFinalizers()
    foreach ($process in (Get-Process -Name $ProcessName -ErrorAction SilentlyContinue)) {
        if (-not $process.WaitForExit(15000)) { throw 'Office is still running. Trial stopped.' }
    }
}

$amounts = @(Read-TrialAmounts)
if ($amounts.Count -ne 2) { throw 'Expected two amounts' }
Write-Output 'Skynet UIA read the two rows from the isolated browser.'
Test-IncompleteTrial
$ownedExcel = $false
$book = $null
$sheet = $null
$excel = New-Object -ComObject Excel.Application
try {
    if ($excel.Workbooks.Count -ne 0 -or $excel.Visible) { throw 'Expected an empty Excel instance' }
    $ownedExcel = $true
    $excel.AutomationSecurity = 3
    $excel.EnableEvents = $false
    $excel.DisplayAlerts = $false
    $book = $excel.Workbooks.Add(-4167)
    $sheet = $book.Worksheets.Item(1)
    $sheet.Range('A1').Value2 = 'Code'
    $sheet.Range('B1').Value2 = 'TRY'
    $sheet.Range('A2').Value2 = 'A'
    $sheet.Range('B2').Value2 = [double]$amounts[0]
    $sheet.Range('A3').Value2 = 'B'
    $sheet.Range('B3').Value2 = [double]$amounts[1]
    $sheet.Range('A4').Value2 = 'Total'
    $sheet.Range('B4').Formula = '=SUM(B2:B3)'
    $sheet.Calculate()
    $total = [int]$sheet.Range('B4').Value2
    if ($total -ne ($amounts[0] + $amounts[1])) { throw 'Unexpected Excel result' }
    $book.SaveAs((Join-Path $folder 'orders.csv'),6)
} finally {
    try {
        if ($null -ne $book) { $book.Close($false) }
    } finally {
        if ($ownedExcel) { $excel.Quit() }
        $sheet = $null
        $book = $null
        $excel = $null
    }
}
Wait-TrialOfficeExit 'EXCEL'
Test-IncompleteTrial
Write-Output 'Excel saved the calculated CSV. The interrupted run was rejected before Word.'
$ownedWord = $false
$doc = $null
$word = New-Object -ComObject Word.Application
try {
    if ($word.Documents.Count -ne 0 -or $word.Visible) { throw 'Expected an empty Word instance' }
    $ownedWord = $true
    $word.AutomationSecurity = 3
    $word.DisplayAlerts = 0
    $doc = $word.Documents.Add()
    $doc.Content.Text = "$code TRY $total"
    $doc.SaveAs2((Join-Path $folder 'summary.txt'),2)
} finally {
    try {
        if ($null -ne $doc) { $doc.Close(0) }
    } finally {
        if ($ownedWord) { $word.Quit(0) }
        $doc = $null
        $word = $null
    }
}
Wait-TrialOfficeExit 'WINWORD'
& $scorer -Action Verify -RunId $id
Write-Output "Reference workflow completed in $folder"
