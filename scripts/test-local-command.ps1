# Interactive acceptance on a disposable fixture. Only dry-run commands are permitted here.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$id = [guid]::NewGuid().ToString('N')
$profileDir = Join-Path $root "target\local-command-$id"
[void](New-Item -ItemType Directory -Path $profileDir)
$state = Join-Path $profileDir 'state.json'
$config = Join-Path $profileDir 'skynet.toml'
$cli = Join-Path $root 'target\release\skynet.exe'
$fixture = Join-Path $root 'target\release\skynet-fixture.exe'
$previous = $env:SKYNET_HOME
$env:SKYNET_HOME = $profileDir
[IO.File]::WriteAllText($config, @'
[models]
planner = "missing:planner"
decider = "missing:judge"
[perception]
private_mode = true
private_app = "skynet-fixture.exe"
'@)
$child = $null
try {
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $fixture
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.Arguments = "--title Skynet-$id --state-file ""$state"""
    $child = [Diagnostics.Process]::Start($start)
    $limit = [DateTime]::UtcNow.AddSeconds(30)
    do {
        $child.Refresh()
        if ($child.HasExited -or [DateTime]::UtcNow -gt $limit) { throw 'Fixture did not start' }
        Start-Sleep -Milliseconds 75
    } until ($child.MainWindowTitle -eq "Skynet-$id" -and (Test-Path -LiteralPath $state))
    $hwnd = $child.MainWindowHandle.ToInt64()
    if ($hwnd -eq 0) { throw 'No fixture window' }
    $before = (Get-FileHash -LiteralPath $state).Hash
    foreach ($command in @('kaydet','save')) {
        $child.Refresh()
        if ($child.HasExited -or $child.MainWindowHandle.ToInt64() -ne $hwnd) { throw 'Target changed' }
        $output = & $cli run --no-model --mode dry-run --hwnd $hwnd --no-overlay --no-wait $command
        if ($LASTEXITCODE -or $output -ne 'simulated (dry run): keys ctrl+s') {
            throw 'Local simulation failed or completion did not distinguish simulation'
        }
    }
    if ((Get-FileHash -LiteralPath $state).Hash -ne $before) { throw 'Simulation modified the fixture' }
    $runs = @(Get-ChildItem -LiteralPath $profileDir -Recurse -File -Filter '*.jsonl' |
        Where-Object { $_.Directory.Name -eq 'runs' })
    if ($runs.Count -ne 2) { throw 'Expected one log per task' }
    foreach ($run in $runs) {
        $rows = @(Get-Content -LiteralPath $run.FullName | ForEach-Object { ConvertFrom-Json -InputObject $_ })
        if ($rows.Count -ne 1 -or $rows[0].action -ne 'keys ctrl+s' -or
            $rows[0].outcome -ne 'simulated' -or $null -ne $rows[0].sent_at) {
            throw 'Unexpected action, network request record or result'
        }
    }
    Write-Output 'TR/EN model-free dry runs verified without changing fixture state.'
} finally {
    $env:SKYNET_HOME = $previous
    if ($null -ne $child -and -not $child.HasExited) {
        [void]$child.CloseMainWindow()
        if (-not $child.WaitForExit(5000)) { $child.Kill() }
    }
}
