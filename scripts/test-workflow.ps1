# Independent QA fixture. Never starts Office, launches a browser, invokes a model or sends input.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Prepare','Verify','SelfTest')][string]$Action,
    [ValidatePattern('\A[0-9a-f]{32}\z')][string]$RunId
)
$ErrorActionPreference = 'Stop'
$root = Join-Path (Split-Path -Parent $PSScriptRoot) 'target'
if ($Action -eq 'Verify') {
    if (-not $RunId) { throw 'Specify the run ID from Prepare' }
} else {
    if ($RunId) { throw 'Each new fixture needs a fresh ID' }
    $RunId = [guid]::NewGuid().ToString('N')
}
$folder = Join-Path $root "office-flow-$RunId"
$page = Join-Path $folder 'orders.html'
$csv = Join-Path $folder 'orders.csv'
$memo = Join-Path $folder 'summary.txt'
$a = 100 + [Convert]::ToInt32($RunId.Substring(0,4),16) % 900
$b = 1000 + [Convert]::ToInt32($RunId.Substring(4,4),16) % 9000
$sum = $a + $b
$code = $RunId.Substring(8,6)
$html = @"
<!doctype html><html lang="tr"><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'">
<title>Skynet $code</title>
<h1>Siparişler / Orders $code</h1>
<table><tr><th>Kod / Code</th><th>Tutar / Amount (TRY)</th></tr>
<tr><td>A</td><td>$a</td></tr><tr><td>B</td><td>$b</td></tr></table></html>
"@
function Test-WorkflowOutput {
    foreach ($path in @($folder,$page,$csv,$memo)) {
        $item = Get-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
        if (-not $item -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { return $false }
        if ($path -ne $folder -and ($item.PSIsContainer -or $item.Length -gt 4096)) { return $false }
    }
    if ([IO.File]::ReadAllText($page) -cne $html) { return $false }
    $rows = [IO.File]::ReadAllLines($csv)
    if ($rows.Count -ne 4 -or $rows[0] -cnotmatch '^Code([,;])TRY$') { return $false }
    $sep = $Matches[1]
    return ($rows[1] -ceq "A$sep$a" -and $rows[2] -ceq "B$sep$b" -and
        $rows[3] -ceq "Total$sep$sum" -and [IO.File]::ReadAllText($memo).Trim() -ceq "$code TRY $sum")
}
if ($Action -eq 'Verify') {
    if (-not (Test-WorkflowOutput)) { throw 'Source, CSV or memo verification failed' }
    Write-Output 'Verified original page, both spreadsheet rows, total and saved summary.'
    return
}
[void](New-Item -ItemType Directory -Path $folder)
[IO.File]::WriteAllText($page,$html)
[IO.File]::WriteAllText($csv,"Code,TRY" + [Environment]::NewLine)
[IO.File]::WriteAllText($memo,'')
if ($Action -eq 'Prepare') {
    Write-Output "Run ID $RunId" $folder
    return
}
if (Test-WorkflowOutput) { throw 'Accepted a no-op' }
foreach ($sep in @(',', ';')) {
    $header = "Code$sep" + 'TRY'
    [IO.File]::WriteAllLines($csv,@($header,"A$sep$a","B$sep$b","Total$sep$sum"))
    [IO.File]::WriteAllText($memo,"$code TRY $sum")
    if (-not (Test-WorkflowOutput)) { throw 'Correct output rejected' }
    [IO.File]::WriteAllLines($csv,@($header,"A$sep$b","B$sep$a","Total$sep$sum"))
    if (Test-WorkflowOutput) { throw 'Swapped cells accepted' }
    [IO.File]::WriteAllLines($csv,@($header,"A$sep$a","B$sep$b","Total$sep$($sum+1)"))
    if (Test-WorkflowOutput) { throw 'Wrong total accepted' }
    [IO.File]::WriteAllLines($csv,@($header,"A$sep$a","B$sep$b","Total$sep$sum"))
    [IO.File]::WriteAllText($memo,"$code TRY $($sum+1)")
    if (Test-WorkflowOutput) { throw 'Wrong summary accepted' }
}
[IO.File]::WriteAllText($memo,"$code TRY $sum")
[IO.File]::AppendAllText($page,'changed')
if (Test-WorkflowOutput) { throw 'Modified source accepted' }
Write-Output 'Synthetic workflow scorer passed. No application was driven.'
