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
    # --detach: the CLI closes its console, re-spawns itself windowless
    # with output on daemon.log (truncated per run, UTF-8), and exits.
    # Launch the INSTALLED copy (not $cli): the re-spawn keeps the
    # parent's exe path, so launching from target\ would lock the build
    # output. Start-Process returns at once (& would wait on the
    # detached child's inherited stdout handles).
    Start-Process -FilePath "$run\mdrv-ds-daemon.exe" -ArgumentList "daemon", "--detach" -WindowStyle Hidden
    Start-Sleep -Milliseconds 800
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

if ($Action -eq 'open') {
    # One-click launcher for the Start Menu shortcut: bring the daemon up
    # if it is down, then the tray GUI. Safe to run repeatedly.
    try { & $PSCommandPath daemon-start } catch { "daemon: $($_.Exception.Message)" }
    $Action = 'gui-start'
}

if ($Action -eq 'shortcut') {
    # Start Menu entry that runs this script's `open` verb, so the repo
    # stays the single source of truth (no installer, no copied launch
    # logic). -File needs an absolute path and quoting.
    $lnk = Join-Path ([Environment]::GetFolderPath('Programs')) 'mdrv-ds-windows.lnk'
    $shell = New-Object -ComObject WScript.Shell
    $s = $shell.CreateShortcut($lnk)
    $s.TargetPath = (Get-Command powershell.exe).Source
    $s.Arguments = "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$PSCommandPath`" open"
    $s.WorkingDirectory = $repo
    $ico = "$env:LOCALAPPDATA\mdrv-ds-windows\icon.ico"
    if (-not (Test-Path $ico)) { $ico = Join-Path $repo 'gui\icon.ico' }
    if (Test-Path $ico) { $s.IconLocation = $ico }
    $s.Description = 'mdrv-ds-windows - DualSense audio, haptics and input'
    $s.Save()
    "shortcut written: $lnk"
    exit 0
}

if ($Action -eq 'shortcut-remove') {
    $lnk = Join-Path ([Environment]::GetFolderPath('Programs')) 'mdrv-ds-windows.lnk'
    if (Test-Path $lnk) { Remove-Item $lnk -Force; "shortcut removed: $lnk" } else { "no shortcut at $lnk" }
    exit 0
}

if ($Action -eq 'gui-autostart') {
    # GUI at logon (separate from the daemon task). `on` uses the same
    # `open` verb as the Start Menu shortcut; the daemon task may already
    # run, `open` no-ops then.
    $mode = if ($Rest) { $Rest[0] } else { 'status' }
    $task = 'mdrv-ds-windows gui'
    if ($mode -eq 'status') {
        # schtasks writes its "not found" to stderr, which Stop turns into
        # a terminating error here — so treat any throw as "off".
        $out = ''
        $ok = $true
        try { $out = schtasks /query /tn $task 2>&1 | Out-String } catch { $ok = $false }
        if ($ok) { 'gui autostart: on'; $out.Trim() } else { 'gui autostart: off' }
        exit 0
    }
    if ($mode -eq 'off') {
        try { schtasks /delete /tn $task /f | Out-Null } catch { 'gui autostart: already off' }
        exit 0
    }
    $tr = "powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File `"$PSCommandPath`" open"
    schtasks /create /tn $task /tr $tr /sc onlogon /rl limited /f
    exit $LASTEXITCODE
}

if ($Action -eq 'gui-start') {
    # GUI is its own cargo workspace (gui/) - see docs/70-gui.md.
    $guiSrc = Join-Path $PSScriptRoot 'gui\target\release\mdrv-ds-gui.exe'
    if (-not (Test-Path $guiSrc)) {
        throw "GUI not built: $guiSrc (run: cargo build --release --manifest-path gui/Cargo.toml)"
    }
    if (Get-Process mdrv-ds-gui -ErrorAction SilentlyContinue) {
        "gui already running (tray icon should be visible) - quit via tray to relaunch"
        exit 0
    }
    $run = "$env:LOCALAPPDATA\mdrv-ds-windows"
    New-Item -ItemType Directory -Force -Path $run > $null
    Copy-Item $guiSrc "$run\mdrv-ds-gui.exe" -Force
    # Taskbar/titlebar icon source (LoadImageW); tray glyph is embedded in the exe.
    $icoSrc = Join-Path $PSScriptRoot 'gui\icon.ico'
    if (Test-Path $icoSrc) { Copy-Item $icoSrc "$run\icon.ico" -Force }
    Start-Process "$run\mdrv-ds-gui.exe"
    "gui started (tray icon; open the dashboard from the tray menu, quit via tray)"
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
