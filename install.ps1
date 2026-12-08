# mdrv-ds's Windows installer. It downloads a release archive, verifies it,
# installs the binaries, offers PATH and logon autostart, and can uninstall.
#
# Install the latest release:
#   powershell -c "irm https://github.com/mdrv/mdrv-ds/releases/latest/download/install.ps1 | iex"
# A pinned version, without autostart:
#   & ([scriptblock]::Create((irm https://github.com/mdrv/mdrv-ds/releases/latest/download/install.ps1))) -Version 0.2.0 -NoAutostart
[CmdletBinding()]
param(
    # The release tag to install, with or without the leading v. Defaults
    # to the latest release. MDRV_DS_VERSION does the same.
    [string]$Version,

    # Where the binaries go. Defaults to %LOCALAPPDATA%\Programs\mdrv-ds
    # (a per-user install needs no elevation). MDRV_DS_INSTALL_DIR does the same.
    [string]$Destination,

    # Leave the PATH alone.
    [switch]$NoModifyPath,

    # Do not register the logon task, and do not start the daemon now.
    [switch]$NoAutostart,

    # Remove the binaries, the PATH entry and the logon tasks. Files under
    # %LOCALAPPDATA%\mdrv-ds and ~\.config\mdrv-ds (logs, caches, config)
    # are kept; delete them by hand if you want a spotless machine.
    [switch]$Uninstall,

    # Print the header of this file: what each switch does.
    [switch]$Help
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$Repo = 'mdrv/mdrv-ds'
$App = 'mdrv-ds'
# The archive this release ships, as the release workflow names it.
$AssetName = 'mdrv-ds-windows-x86_64.zip'

function Write-Step([string]$Message) { Write-Information "== $Message" -InformationAction Continue }

if ($Help) {
    if ($PSCommandPath) {
        Get-Content $PSCommandPath | Select-Object -First 28
    }
    else {
        # Invoked through the scriptblock trick: there is no file to read.
        Write-Host 'mdrv-ds installer. Switches: -Version <tag>, -Destination <dir>,'
        Write-Host '-NoModifyPath, -NoAutostart, -Uninstall, -Help. See the header of'
        Write-Host 'install.ps1 in the mdrv/mdrv-ds repository for the full text.'
    }
    exit 0
}

if ($PSVersionTable.PSVersion.Major -lt 5) {
    throw "mdrv-ds install needs PowerShell 5 or later (you have $($PSVersionTable.PSVersion))"
}
# GitHub serves downloads over TLS 1.2 only; Windows PowerShell 5 needs it asked for.
if ($PSVersionTable.PSVersion.Major -lt 6) {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072
}

if (-not $Destination) { $Destination = $env:MDRV_DS_INSTALL_DIR }
if (-not $Destination) { $Destination = Join-Path $env:LOCALAPPDATA 'Programs\mdrv-ds' }
if (-not [IO.Path]::IsPathRooted($Destination)) {
    $Destination = Join-Path (Get-Location) $Destination
}
if (-not $NoModifyPath -and $env:MDRV_DS_NO_MODIFY_PATH) { $NoModifyPath = $true }
if (-not $NoAutostart -and $env:MDRV_DS_NO_AUTOSTART) { $NoAutostart = $true }

function Get-UserPathRaw {
    # Read HKCU's Path unexpanded, so %...% entries another tool wrote survive.
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment')
    if (-not $key) { return '' }
    try {
        return [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    }
    finally {
        $key.Close()
    }
}

function Set-UserPathRaw([string]$Value) {
    # ExpandString keeps %...% entries expanding for the processes that read them.
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
    if (-not $key) { throw 'HKCU\Environment is missing; cannot edit your PATH' }
    try {
        $key.SetValue('Path', $Value, [Microsoft.Win32.RegistryValueKind]::ExpandString)
    }
    finally {
        $key.Close()
    }
    Add-Type -Namespace Win32 -Name NativeMethods -MemberDefinition `
        '[DllImport("user32.dll", SetLastError = false, CharSet = CharSet.Auto)]
    public static extern IntPtr SendMessageTimeout(IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam, uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);'
    $result = [UIntPtr]::Zero
    [Win32.NativeMethods]::SendMessageTimeout([IntPtr]0xffff, 0x1a, [UIntPtr]::Zero, 'Environment', 2, 5000, [ref]$result) | Out-Null
}

# ---- uninstall --------------------------------------------------------------

if ($Uninstall) {
    Write-Step 'Uninstalling mdrv-ds'
    $cli = Join-Path $Destination "$App.exe"
    if (Test-Path $cli) {
        # PS 5.1 wraps native stderr in error records; under Stop that
        # escalates, so swallow the failures a partial install produces.
        try { & $cli autostart off 2>$null } catch { }
    }
    cmd /c "schtasks /delete /tn mdrv-ds-gui /f 2>nul"
    $userPath = Get-UserPathRaw
    $entries = $userPath -split ';' | Where-Object { $_ -and $_ -ne $Destination }
    if (($entries -join ';') -ne $userPath.Trim(';')) {
        Set-UserPathRaw ($entries -join ';')
        Write-Step "removed $Destination from your PATH"
    }
    if (Test-Path $Destination) {
        Remove-Item $Destination -Recurse -Force
        Write-Step "removed $Destination"
    }
    Write-Step "kept $env:LOCALAPPDATA\mdrv-ds (logs, cache) and ~\.config\mdrv-ds (config) - delete them by hand"
    exit 0
}

# ---- resolve the release ----------------------------------------------------

$arch = $env:PROCESSOR_ARCHITECTURE
if ($arch -ne 'AMD64') {
    throw "mdrv-ds ships x86_64 Windows binaries only (you have $arch); build from source for other arms"
}

if (-not $Version) { $Version = $env:MDRV_DS_VERSION }
if ($Version) {
    $Version = $Version.TrimStart('v')
    $tag = "v$Version"
    Write-Step "Installing mdrv-ds $tag"
}
else {
    Write-Step 'Looking up the latest mdrv-ds release'
    try {
        $latest = Invoke-RestMethod "https://api.github.com/repos/$Repo/releases/latest"
    }
    catch {
        throw "could not find the latest release ($($_.Exception.Message)). If GitHub's API rate-limited this machine, pin one: -Version 0.2.0 (or MDRV_DS_VERSION)."
    }
    $tag = $latest.tag_name
    Write-Step "Installing mdrv-ds $tag (the latest release)"
}

$base = "https://github.com/$Repo/releases/download/$tag"
$tmp = Join-Path ([IO.Path]::GetTempPath()) "mdrv-ds-install-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $tmp | Out-Null

# ---- download and install; the temp tree always goes away ------------------

try {
    Write-Step "Downloading $AssetName"
    $zip = Join-Path $tmp $AssetName
    Invoke-WebRequest "$base/$AssetName" -OutFile $zip -UseBasicParsing
    Invoke-WebRequest "$base/SHA256SUMS.txt" -OutFile (Join-Path $tmp 'SHA256SUMS.txt') -UseBasicParsing

    $line = Get-Content (Join-Path $tmp 'SHA256SUMS.txt') |
        Where-Object { ($_ -split '\s+')[-1] -eq $AssetName } |
        Select-Object -First 1
    if (-not $line) { throw "SHA256SUMS.txt does not mention $AssetName" }
    $expected = ($line -split '\s+')[0]
    $actual = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
    if ($actual -ne $expected.ToLower()) {
        throw "the downloaded $AssetName does not match SHA256SUMS.txt: got $actual, want $($expected.ToLower())"
    }
    Write-Step 'Verified the archive against SHA256SUMS.txt'

    Expand-Archive $zip -DestinationPath $tmp
    $inner = Get-ChildItem $tmp -Directory | Where-Object Name -like "$App-*" | Select-Object -First 1
    if (-not $inner) { throw "the archive has no $App-* directory" }

    $replaced = Test-Path (Join-Path $Destination "$App.exe")
    New-Item -ItemType Directory -Force -Path $Destination | Out-Null
    Copy-Item (Join-Path $inner.FullName '*') $Destination -Recurse -Force
    if ($replaced) {
        Write-Step "Replaced the previous install at $Destination"
    }
    else {
        Write-Step "Installed to $Destination"
    }
}
finally {
    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

# ---- PATH -------------------------------------------------------------------

if (-not $NoModifyPath) {
    $userPath = Get-UserPathRaw
    $parts = $userPath -split ';' | Where-Object { $_ }
    if ($parts -notcontains $Destination) {
        Set-UserPathRaw ((@($Destination) + $parts) -join ';')
        Write-Step "Added $Destination to your PATH (new shells see it)"
    }
    else {
        Write-Step "$Destination is already on your PATH"
    }
}

# ---- autostart and a running daemon ----------------------------------------

$cli = Join-Path $Destination "$App.exe"
if (-not $NoAutostart) {
    # Registers the hidden logon task; the CLI deploys a copy of itself to
    # %LOCALAPPDATA%\mdrv-ds so the running daemon never locks this exe.
    & $cli autostart on
    if ($LASTEXITCODE -ne 0) { throw "registering the logon task failed (exit $LASTEXITCODE)" }
    & $cli daemon --detach
    if ($LASTEXITCODE -ne 0) { throw "starting the daemon failed (exit $LASTEXITCODE)" }
    Write-Step "The daemon is starting (log: $env:LOCALAPPDATA\mdrv-ds\daemon.log)"
}

Write-Step 'Done. Useful paths:'
Write-Host "  config   ~\.config\mdrv-ds\config.toml   (chords, dead zone, [launcher])"
Write-Host "  games    ~\.config\mdrv-ds\games.toml    (the launcher's covers)"
Write-Host "  logs     $env:LOCALAPPDATA\mdrv-ds\daemon.log"
Write-Host '  in game  hold PS + options for the game launcher'
exit 0
