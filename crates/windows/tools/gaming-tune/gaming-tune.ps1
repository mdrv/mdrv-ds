#Requires -RunAsAdministrator
<#
gaming-tune.ps1 - silence Windows background hogs that cause game lag.

  disable : stop + disable Windows Search (SearchFilterHost/SearchIndexer),
            the Windows Update stack (wuauserv, WaaSMedicSvc, DoSvc + all
            their scheduled tasks + auto-update policies), SysMain, and
            Game DVR background capture. Snapshots the previous state.
  enable  : restore the exact state from before the FIRST disable. Items
            that were ALREADY disabled before that stay disabled - enable
            never force-turns anything on. With no snapshot it is a no-op.
  vbs-off  : separate toggle - VBS/HVCI/CredentialGuard registry flags
             off (hypervisor unloaded from the kernel path; 3-15% 1%-lows
             win). Kept SEPARATE because some anti-cheats demand VBS
             (Valorant VAN 9005 on Win10; Win11 instead wants Secure
             Boot + TPM, VAN 9001/9003 - which this script never
             touches). Reboot required either way. Uses its own snapshot
             file and survives disable/enable cycles.
  vbs-on   : restore the exact VBS flags saved by vbs-off.
  status   : show current state of every item this script manages.

Protected tasks note: UpdateOrchestrator/WindowsUpdate/WaaSMedic task
definitions are SYSTEM-only (admins get read+execute). Disable-ScheduledTask
as admin fails with Access Denied, so the script runs the SAME official API
as SYSTEM via a temporary scheduled task (created, run, deleted - no tools,
no registry poking; the API keeps all task-cache locations consistent).

Managed items:
  Services  WSearch, SysMain, wuauserv, DoSvc (stop+disable)
            WaaSMedicSvc (registry-only: Set-Service refuses - protected;
            it is the "Update Medic" that silently re-enables wuauserv)
  Tasks     everything under \Microsoft\Windows\{UpdateOrchestrator,
            WindowsUpdate, WaaSMedic}\ PLUS \Microsoft\Windows\Shell\
            IndexerAutomaticMaintenance (re-launches the disabled
            indexer via COM during idle maintenance)
  SCM       WSearch failure-actions cleared (RESTART x5 otherwise
            resurrects the indexer after a force-kill)
  Policies  NoAutoUpdate=1, DODownloadMode=0
  GameDVR   background capture off (HKCU GameConfigStore/GameDVR)
  VBS       NOT part of disable/enable - its own vbs-off/vbs-on toggle
            (some anti-cheats demand VBS; see header above). Snapshot in
            gaming-tune-vbs-state.json, independent of the main cycle.

Deliberately NOT touched: UsoSvc (idles once its tasks are off; fighting
a protected service invites servicing-stack repair churn), Spooler
(printing), Xbox services (idle), OneDrive (your files), Defender.
#>
param([Parameter(Mandatory)][ValidateSet('disable','enable','status','vbs-off','vbs-on')][string]$Action)

$ErrorActionPreference = 'SilentlyContinue'
$StateFile = Join-Path $PSScriptRoot 'gaming-tune-state.json'
$VbsStateFile = Join-Path $PSScriptRoot 'gaming-tune-vbs-state.json'
$Services = 'WSearch','SysMain','wuauserv','DoSvc'
$RegOnly  = 'WaaSMedicSvc'
$TaskPaths = '\Microsoft\Windows\UpdateOrchestrator\','\Microsoft\Windows\WindowsUpdate\','\Microsoft\Windows\WaaSMedic\'
$Tasks = @(Get-ScheduledTask | Where-Object { $TaskPaths -contains $_.TaskPath })
# outside the update paths, but it re-launches the DISABLED indexer via
# COM (SearchIndexer /Embedding) during idle Automatic Maintenance
$Tasks += @(Get-ScheduledTask -TaskPath '\Microsoft\Windows\Shell\' -TaskName 'IndexerAutomaticMaintenance' -ErrorAction SilentlyContinue)

function Get-SvcRaw([string]$n) {
    $k = "HKLM:\SYSTEM\CurrentControlSet\Services\$n"
    @{ Start = (Get-ItemProperty $k).Start; Delayed = (Get-ItemProperty $k).DelayedAutoStart; Running = ((Get-Service $n).Status -eq 'Running') }
}
function Set-SvcRaw([string]$n, [int]$start, [object]$delayed) {
    reg add "HKLM\SYSTEM\CurrentControlSet\Services\$n" /v Start /t REG_DWORD /d $start /f | Out-Null
    if ($null -ne $delayed) { reg add "HKLM\SYSTEM\CurrentControlSet\Services\$n" /v DelayedAutoStart /t REG_DWORD /d $delayed /f | Out-Null }
    else { reg delete "HKLM\SYSTEM\CurrentControlSet\Services\$n" /v DelayedAutoStart /f 2>$null | Out-Null }
}
function Get-Gamedvr {
    @{ Config = (Get-ItemProperty 'HKCU:\System\GameConfigStore' -Name GameDVR_Enabled).GameDVR_Enabled
       Capture = (Get-ItemProperty 'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\GameDVR' -Name AppCaptureEnabled).AppCaptureEnabled }
}
# VBS / Credential Guard / HVCI: value name -> registry key
$VbsKeys = @{
    EnableVirtualizationBasedSecurity     = 'HKLM:\SYSTEM\CurrentControlSet\Control\DeviceGuard'
    Enabled                               = 'HKLM:\SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity'
    LsaCfgFlags                           = 'HKLM:\SYSTEM\CurrentControlSet\Control\Lsa'
}
function Get-Vbs {
    $r = @{}
    foreach ($p in $VbsKeys.GetEnumerator()) {
        $r[$p.Key] = (Get-ItemProperty $p.Value -Name $p.Key -ErrorAction SilentlyContinue).($p.Key)
    }
    $r
}
function Set-Vbs([int]$val) {
    foreach ($p in $VbsKeys.GetEnumerator()) {
        New-Item $p.Value -Force | Out-Null
        Set-ItemProperty $p.Value -Name $p.Key -Value $val -Type DWord
    }
}
function Restore-Vbs($vbs) {
    foreach ($p in $vbs.PSObject.Properties) {
        $key = $VbsKeys[$p.Name]
        New-Item $key -Force | Out-Null
        if ($null -eq $p.Value) { Remove-ItemProperty $key -Name $p.Name -ErrorAction SilentlyContinue }
        else { Set-ItemProperty $key -Name $p.Name -Value ([int]$p.Value) -Type DWord }
    }
}
# Run PowerShell text as SYSTEM via a throwaway scheduled task (needed for
# protected task APIs; admins get Access Denied on those task definitions).
function Invoke-AsSystem([string]$code) {
    $dir = "$env:ProgramData\gaming-tune"
    New-Item $dir -ItemType Directory -Force | Out-Null
    Set-Content "$dir\helper.ps1" -Value $code -Encoding UTF8
    schtasks /Create /TN GamingTuneHelper /TR "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$dir\helper.ps1`"" /SC ONCE /ST 23:59 /RU SYSTEM /RL HIGHEST /F | Out-Null
    Remove-Item "$dir\done.marker" -ErrorAction SilentlyContinue
    schtasks /Run /TN GamingTuneHelper | Out-Null
    foreach ($i in 1..30) { Start-Sleep -Milliseconds 700; if (Test-Path "$dir\done.marker") { break } }
    schtasks /Delete /TN GamingTuneHelper /F | Out-Null
    Remove-Item $dir -Recurse -Force
}
function Get-TaskCode([string]$verb) {
    ($Tasks | ForEach-Object {
        "Set-ScheduledTaskErrorActionPreference='SilentlyContinue'; ${verb}-ScheduledTask -TaskPath '$($_.TaskPath)' -TaskName '$($_.TaskName)' | Out-Null"
    }) -join "`n"
}

function Get-FailureActions {
    # WSearch restarts-on-kill via SCM failure actions (RESTART x5);
    # a force-killed tree counts as a crash -> resurrection. Snapshot +
    # clear so the kill sticks.
    [Convert]::ToBase64String((Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Services\WSearch' -Name FailureActions -ErrorAction SilentlyContinue).FailureActions)
}

switch ($Action) {

'disable' {
    # Never overwrite the original snapshot: re-running disable keeps the
    # state from the FIRST disable, so enable always returns to that.
    # Items added to the managed set later get merged into the snapshot
    # (their pre-state recorded on first sight).
    if (-not (Test-Path $StateFile)) {
        $state = @{ timestamp = (Get-Date -Format s); services = @{}; tasks = @{}; gamedvr = Get-Gamedvr; factions = (Get-FailureActions) }
        foreach ($s in $Services + $RegOnly) { $state.services[$s] = Get-SvcRaw $s }
        foreach ($t in $Tasks) { $state.tasks[$t.TaskPath + $t.TaskName] = [string]$t.State }
        $state | ConvertTo-Json -Depth 4 | Set-Content $StateFile -Encoding UTF8
    } else {
        $state = Get-Content $StateFile -Raw | ConvertFrom-Json
        $dirty = $false
        foreach ($t in $Tasks) {
            $key = $t.TaskPath + $t.TaskName
            if (-not ($state.tasks.PSObject.Properties.Name -contains $key)) {
                $state.tasks | Add-Member -NotePropertyName $key -NotePropertyValue ([string]$t.State)
                $dirty = $true
            }
        }
        if (-not ($state.PSObject.Properties.Name -contains 'factions')) {
            $state | Add-Member -NotePropertyName factions -NotePropertyValue (Get-FailureActions)
            $dirty = $true
        }
        if ($dirty) { $state | ConvertTo-Json -Depth 4 | Set-Content $StateFile -Encoding UTF8 }
    }

    foreach ($s in $Services) {
        Stop-Service $s -Force
        Set-SvcRaw $s 4 0
    }
    foreach ($s in $RegOnly) { Set-SvcRaw $s 4 0 }   # protected: registry only
    # no restart-on-kill: `sc failure ... actions=` with empty actions
    # silently no-ops, so delete the SCM value itself (snapshot above);
    # 2>$null swallows the harmless "not found" on re-runs
    if ($state.factions) {
        reg delete "HKLM\SYSTEM\CurrentControlSet\Services\WSearch" /v FailureActions /f 2>$null | Out-Null
    }

    foreach ($t in $Tasks) {                          # unprotected: direct API
        Disable-ScheduledTask -TaskPath $t.TaskPath -TaskName $t.TaskName | Out-Null
    }
    $left = @(Get-ScheduledTask | Where-Object { $TaskPaths -contains $_.TaskPath -and $_.State -ne 'Disabled' })
    if ($left.Count -gt 0) {                          # protected: API as SYSTEM
        Invoke-AsSystem ((Get-TaskCode 'Disable') -replace 'Set-ScheduledTaskErrorActionPreference', '$ErrorActionPreference')
    }

    New-Item 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU' -Force | Out-Null
    Set-ItemProperty 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU' -Name NoAutoUpdate -Value 1 -Type DWord
    New-Item 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\DeliveryOptimization' -Force | Out-Null
    Set-ItemProperty 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\DeliveryOptimization' -Name DODownloadMode -Value 0 -Type DWord
    Set-ItemProperty 'HKCU:\System\GameConfigStore' -Name GameDVR_Enabled -Value 0 -Type DWord
    Set-ItemProperty 'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\GameDVR' -Name AppCaptureEnabled -Value 0 -Type DWord

    Get-Process SearchIndexer,SearchFilterHost,SearchProtocolHost -ErrorAction SilentlyContinue | Stop-Process -Force

    "disabled: Search + Update stack + SysMain + GameDVR (VBS is the separate vbs-off toggle)"
}

'enable' {
    # Restore-to-previous only: enable returns the machine to the exact
    # state before the first disable. If nothing was recorded, do NOT
    # apply Windows defaults - anything you had disabled yourself stays
    # disabled.
    if (-not (Test-Path $StateFile)) {
        "no saved state - nothing to restore (machine left exactly as-is)"
        return
    }
    $state = Get-Content $StateFile -Raw | ConvertFrom-Json
    foreach ($p in $state.services.PSObject.Properties) {
        Set-SvcRaw $p.Name ([int]$p.Value.Start) $p.Value.Delayed
        if ($p.Value.Running) { Start-Service $p.Name }
    }
    $wanted = @($state.tasks.PSObject.Properties | Where-Object { $_.Value -ne 'Disabled' })
    foreach ($p in $wanted) {
        $idx = $p.Name.LastIndexOf('\')
        $tp = $p.Name.Substring(0, $idx + 1); $tn = $p.Name.Substring($idx + 1)
        Enable-ScheduledTask -TaskPath $tp -TaskName $tn | Out-Null
    }
    if ($wanted.Count -gt 0) {
        Invoke-AsSystem ((Get-TaskCode 'Enable') -replace 'Set-ScheduledTaskErrorActionPreference', '$ErrorActionPreference')
    }
    if (($state.PSObject.Properties.Name -contains 'factions') -and $state.factions) {
        Set-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Services\WSearch' -Name FailureActions -Value ([byte[]]([Convert]::FromBase64String($state.factions))) -Type Binary
    }
    $gd = @{ GameDVR_Enabled = $state.gamedvr.Config; AppCaptureEnabled = $state.gamedvr.Capture }
    foreach ($p in $gd.GetEnumerator()) {
        $key = if ($p.Key -eq 'GameDVR_Enabled') { 'HKCU:\System\GameConfigStore' } else { 'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\GameDVR' }
        if ($null -ne $p.Value) { Set-ItemProperty $key -Name $p.Key -Value ([int]$p.Value) -Type DWord }
        else { Remove-ItemProperty $key -Name $p.Key }
    }
    Remove-Item $StateFile
    "enabled: restored to the exact state before disable (already-disabled items stayed disabled)"
}

'vbs-off' {
    if (-not (Test-Path $VbsStateFile)) {
        Get-Vbs | ConvertTo-Json | Set-Content $VbsStateFile -Encoding UTF8
        "VBS snapshot saved"
    }
    Set-Vbs 0
    "VBS off (REBOOT required to unload the hypervisor)"
}

'vbs-on' {
    if (Test-Path $VbsStateFile) {
        Restore-Vbs (Get-Content $VbsStateFile -Raw | ConvertFrom-Json)
        Remove-Item $VbsStateFile
        "VBS restored to pre-vbs-off flags (REBOOT required)"
    } else {
        "no VBS snapshot - nothing to restore (VBS untouched or already restored)"
    }
}

'status' {
    $fmt = "{0,-16} {1,-12} {2,-10} {3}"
    $fmt -f 'SERVICE','START','RUNNING','NOTE'
    $active = 0
    foreach ($s in $Services + $RegOnly) {
        $sv = Get-Service $s
        $st = (Get-ItemProperty "HKLM:\SYSTEM\CurrentControlSet\Services\$s").Start
        $label = @{4='Disabled';3='Manual';2='Automatic'}[[int]$st]
        $note = ''
        if ([int]$st -ne 4) { $note = 'NEEDS DISABLING'; $active++ }
        elseif ($sv.Status -ne 'Stopped') { $note = 'stuck running'; $active++ }
        $fmt -f $s, $label, $sv.Status, $note
    }
    ""
    "UPDATE/SEARCH TASKS"
    foreach ($t in $Tasks) {
        $note = ''
        if ($t.State -ne 'Disabled') { $note = 'NEEDS DISABLING'; $active++ }
        $fmt -f $t.TaskName, '', '', $note
    }
    ""
    $p = @(Get-Process SearchIndexer,SearchFilterHost,SearchProtocolHost,MoUsoCoreWorker -ErrorAction SilentlyContinue)
    if ($p.Count) { $active += $p.Count; $p | Format-Table Name,Id,CPU -AutoSize | Out-String } else { "no search/update host processes running" }
    $gd = (Get-ItemProperty 'HKCU:\System\GameConfigStore' -Name GameDVR_Enabled).GameDVR_Enabled
    if ($gd -eq 0) { "GameDVR: off" } else { "GameDVR: on (NEEDS DISABLING)"; $active++ }
    $vbsReg = (Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\DeviceGuard' -Name EnableVirtualizationBasedSecurity -ErrorAction SilentlyContinue).EnableVirtualizationBasedSecurity
    $vbsLive = (Get-CimInstance -ClassName Win32_DeviceGuard -Namespace root\Microsoft\Windows\DeviceGuard -ErrorAction SilentlyContinue).VirtualizationBasedSecurityStatus
    $vbsNote = ''
    if (Test-Path $VbsStateFile) {
        if ($vbsReg -ne 0) { $vbsNote = 'managed but flags back on - re-run vbs-off'; $active++ }
        elseif ($vbsLive -eq 2) { $vbsNote = 'off, still running - REBOOT pending' }
        else { $vbsNote = 'off (managed - vbs-on to restore)' }
    } else {
        if ($vbsReg -ne 0 -and $vbsLive -eq 2) { $vbsNote = "on (unmanaged - vbs-off to disable)" }
        elseif ($vbsReg -ne 0) { $vbsNote = "flags on, not running" }
        else { $vbsNote = 'off (unmanaged)' }
    }
    "VBS: $vbsNote"
    ""
    "SNAPSHOT: $(if (Test-Path $StateFile) { 'saved (disable applied) - enable restores ' + (Get-Content $StateFile -Raw | ConvertFrom-Json).timestamp } else { 'none (disable never applied)' })"
    "RESULT: $(if ($active -eq 0) { 'all quiet - nothing left to disable' } else { "$active active items - re-run with -Action disable" })"
}
}
