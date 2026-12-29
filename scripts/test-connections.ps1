# Offline acceptance. Does not observe the desktop, send actions or request model inference.
# Use -Clients only with installed official clients. Writes isolated disposable config directories.
[CmdletBinding()]
param([switch]$Clients)
$ErrorActionPreference = 'Stop'
# Windows PowerShell may otherwise put a byte order mark before the first JSON line.
[Console]::InputEncoding = [Text.UTF8Encoding]::new($false)
$root = Split-Path -Parent $PSScriptRoot
$cli = Join-Path $root 'target\release\skynet.exe'
$folder = Join-Path $root ('target\client-check-' + [guid]::NewGuid().ToString('N'))
$previous = @{}
function Set-TestVariable([string]$Name, [string]$Value) {
    $previous[$Name] = [Environment]::GetEnvironmentVariable($Name, 'Process')
    [Environment]::SetEnvironmentVariable($Name, $Value, 'Process')
}
[void][IO.Directory]::CreateDirectory($folder)
Push-Location -LiteralPath $folder
try {
    Set-TestVariable SKYNET_HOME "$folder\profile"
    Set-TestVariable CODEX_HOME "$folder\codex"
    Set-TestVariable CLAUDE_CONFIG_DIR "$folder\claude"
    Set-TestVariable DISABLE_AUTOUPDATER '1'
    Set-TestVariable CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC '1'
    foreach ($dir in $env:CODEX_HOME,$env:CLAUDE_CONFIG_DIR) { [void][IO.Directory]::CreateDirectory($dir) }
    $request = @(
        '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"local-check","version":"1"}}}'
        '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}'
        '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"set_mode","arguments":{"mode":"drive"}}}'
    )
    $responses = @{}
    $request | & $cli mcp --no-model --no-overlay | ForEach-Object {
        $msg = $_ | ConvertFrom-Json
        $responses[[int]$msg.id] = $msg.result
    }
    if ($LASTEXITCODE -or $responses[1].serverInfo.name -ne 'skynet') { throw 'Initialization failed' }
    foreach ($tool in 'act','observe','run_task','stop','task_status','set_mode') {
        if ($tool -notin $responses[2].tools.name) { throw "Missing tool $tool" }
    }
    if (!$responses[3].isError -or $responses[3].content[0].text -notmatch 'allow-live') { throw 'Unexpected live control response' }
    Write-Output 'MCP initialization, tool discovery and live control refusal passed.'
    if ($Clients) {
        foreach ($name in 'codex','claude') {
            $client = (Get-Command "$name.exe" -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
            & $cli connect $name --apply | Out-Null
            if ($LASTEXITCODE) { throw "$name registration failed" }
            $config = if ($name -eq 'codex') { "$env:CODEX_HOME\config.toml" } else { "$env:CLAUDE_CONFIG_DIR\.claude.json" }
            if (!(Test-Path -LiteralPath $config)) { throw "No isolated config for $name" }
            $registered = & $client mcp get skynet | Out-String
            if ($LASTEXITCODE -or $registered -notmatch 'skynet.exe' -or $registered -notmatch '--no-model' -or $registered -match '--allow-live') { throw "$name registration mismatch" }
            Write-Output "$name registration verified in the test profile."
        }
    }
} finally {
    Pop-Location
    foreach ($name in $previous.Keys) { [Environment]::SetEnvironmentVariable($name, $previous[$name], 'Process') }
    Write-Output "Isolated test files in $folder"
}
