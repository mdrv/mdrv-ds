[CmdletBinding()]
param(
    [Parameter(Position = 0)]
    [string]$Action = 'status',

    [Parameter(Position = 1, ValueFromRemainingArguments = $true)]
    [string[]]$Rest,

    [string]$GameDir
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $MyInvocation.MyCommand.Path
$cli = Join-Path $repo 'target\release\mdrv-ds-windows.exe'

if ($Action -eq 'build') {
    cargo build --release --manifest-path (Join-Path $repo 'Cargo.toml')
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
    $Action = 'install'
}

if ($Action -eq 'daemon-start') {
    if (-not (Test-Path $cli)) { throw "CLI not built: $cli (run: .\mdrv-ds-windows.ps1 build)" }
    $existing = Get-Process mdrv-ds-daemon -ErrorAction SilentlyContinue
    if ($existing) {
        "daemon already running (pid $($existing.Id)) - use daemon-stop first"
        exit 0
    }
    $run = "$env:LOCALAPPDATA\mdrv-ds-windows"
    New-Item -ItemType Directory -Force -Path $run > $null
    Copy-Item $cli "$run\mdrv-ds-daemon.exe" -Force
    # Intermediate hidden shell so the daemon (with redirected logs) is a
    # grandchild - launcher-tree kills cannot reach it.
    Start-Process powershell -WindowStyle Hidden -ArgumentList @(
        '-NoProfile', '-Command',
        "& '$run\mdrv-ds-daemon.exe' daemon *> '$run\daemon.log'"
    )
    "daemon started (from $run - target\release stays unlocked for rebuilds; log: $run\daemon.log)"
    exit 0
}

if ($Action -eq 'autostart') {
    # Delegates to the CLI verb (self-deploys the daemon exe + registers
    # the hidden logon task via schtasks XML).
    if (-not (Test-Path $cli)) { throw "CLI not built: $cli (run: .\mdrv-ds-windows.ps1 build)" }
    $mode = if ($Rest) { $Rest[0] } else { 'status' }
    & $cli autostart $mode
    exit $LASTEXITCODE
}

if ($Action -eq 'daemon-stop') {
    Get-CimInstance Win32_Process | Where-Object { $_.Name -match '^mdrv-ds' -and $_.CommandLine -match 'daemon' } |
        ForEach-Object { Stop-Process -Id $_.ProcessId -Force; "stopped pid $($_.ProcessId) ($($_.Name))" }
    exit 0
}

if (-not (Test-Path $cli)) {
    throw "CLI not built yet: $cli (run: .\mdrv-ds-windows.ps1 build)"
}

$cliArgs = @($Action)
if ($Rest) { $cliArgs += $Rest }
if ($GameDir) { $cliArgs += @('--game-dir', $GameDir) }
& $cli @cliArgs
exit $LASTEXITCODE
