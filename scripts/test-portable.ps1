# Verify a locally built package against the release binaries before executing its CLI.
[CmdletBinding()]
param(
    [ValidatePattern('\A[0-9]+\.[0-9]+\.[0-9]+(?:-[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)*)?\z')]
    [string]$Version = '0.1.0-alpha.10'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$archive = Join-Path $root "target\portable\Skynet-$Version-windows-x64.zip"
$expected = (Get-Content -LiteralPath "$archive.sha256" -Raw).Split(' ')[0]
if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $expected) {
    throw 'ZIP checksum mismatch'
}
$folder = Join-Path $root ("target\portable-check-" + [guid]::NewGuid().ToString('N'))
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [IO.Compression.ZipFile]::OpenRead($archive)
try {
    $entries = @($zip.Entries | ForEach-Object { $_.FullName })
    $binaries = @('skynet.exe', 'skynet-desktop.exe', 'skynet-fixture.exe')
    $docs = @('BASLANGIC.txt', 'LICENSE', 'LICENSE-silero-vad', 'README.md', 'README.en.md', 'REKABET-PLANI.md')
    $other = @($entries | Where-Object { $_ -notin ($binaries + $docs) })
    if ($other.Count -ne 26 -or ($other -cnotmatch '^eval/tasks/(basic|bilingual|office)/[a-z0-9-]+\.toml$')) {
        throw 'Unexpected package contents'
    }
    if (($entries | Sort-Object -Unique).Count -ne $entries.Count) { throw 'Duplicate entry' }
    foreach ($required in ($binaries + $docs)) {
        if ($required -cnotin $entries) { throw "Missing $required" }
    }
} finally {
    $zip.Dispose()
}
[IO.Compression.ZipFile]::ExtractToDirectory($archive, $folder)
foreach ($exe in $binaries) {
    $built = (Get-FileHash -LiteralPath (Join-Path $root "target\release\$exe")).Hash
    if ((Get-FileHash -LiteralPath (Join-Path $folder $exe)).Hash -ne $built) {
        throw "Release binary mismatch for $exe"
    }
}
foreach ($entry in $other) {
    $source = (Get-FileHash -LiteralPath (Join-Path $root $entry)).Hash
    if ((Get-FileHash -LiteralPath (Join-Path $folder $entry)).Hash -ne $source) {
        throw 'Packaged task differs from source'
    }
}
$cli = Join-Path $folder 'skynet.exe'
$savedHome = $env:SKYNET_HOME
Push-Location -LiteralPath $folder
try {
    $env:SKYNET_HOME = Join-Path $folder 'profile'
    foreach ($suite in 'basic', 'bilingual', 'office') {
        & $cli eval --suite $suite --validate --dir (Join-Path $folder 'eval\tasks')
        if ($LASTEXITCODE) { throw "Failed to validate $suite" }
    }
    $sample = '{"suite":"sample","results":[{"id":"a","attempt":1,"success":true,"skipped":null,"duration_ms":42,"turns":1,"usage_events":1,"estimated_planner_usd":0.001}]}'
    $first = Join-Path $folder 'first.json'
    $next = Join-Path $folder 'next.json'
    [IO.File]::WriteAllText($first, $sample)
    [IO.File]::WriteAllText($next, $sample.Replace('true','false'))
    $table = & $cli compare $first $next
    if ($LASTEXITCODE -or -not ($table -match "^2\s+0/1\s+42\s+42\s+unknown\s+1$")) {
        throw 'Offline comparison did not identify the synthetic regression'
    }
    if (Test-Path -LiteralPath $env:SKYNET_HOME) { throw 'Local checks unexpectedly created a profile' }
    Write-Output 'ZIP, three release binaries, 26 tasks and synthetic comparison verified.'
} finally {
    Pop-Location
    $env:SKYNET_HOME = $savedHome
}
