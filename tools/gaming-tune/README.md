# win-gaming-tune (part of mdrv-ds-windows, tools/gaming-tune/)

Silence Windows 11 background work that hurts game frame pacing.
One script, five verbs, fully reversible. Rationale and context:
[../../docs/60-gaming-tune.md](../../docs/60-gaming-tune.md).
The two `*-state.json` files next to the script are machine-local
revert snapshots (gitignored) - deleting them makes `enable` a no-op.

```
powershell -ExecutionPolicy Bypass -File gaming-tune.ps1 -Action disable     # apply
powershell -ExecutionPolicy Bypass -File gaming-tune.ps1 -Action status      # dry-run
powershell -ExecutionPolicy Bypass -File gaming-tune.ps1 -Action enable      # revert
powershell -ExecutionPolicy Bypass -File gaming-tune.ps1 -Action vbs-off     # separate toggle
powershell -ExecutionPolicy Bypass -File gaming-tune.ps1 -Action vbs-on      # ...its revert
```

## Semantics (important)

- `disable` snapshots the exact state of everything it touches into
  `gaming-tune-state.json` **the first time** and only then changes it.
  Re-running `disable` never overwrites the snapshot.
- `enable` restores that exact pre-disable state. Items that were ALREADY
  disabled before (e.g. DiagTrack) stay disabled — enable never
  force-turns anything on. No saved snapshot = no-op, never "Windows
  defaults".

## What gets disabled

| Item | How | Effect |
| --- | --- | --- |
| WSearch (Windows Search) | stop + service Disabled **+ SCM failure-actions cleared (default RESTART x5)** **+ IndexerAutomaticMaintenance task disabled** | SearchIndexer/SearchFilterHost/SearchProtocolHost family gone; file-name search still works, content search unindexed. The indexer is a DCOM server (`/Embedding`): idle Automatic Maintenance re-launched the disabled service once — all three resurrection paths now closed (mdrv-ds-windows docs/20 #25) |
| wuauserv, DoSvc, SysMain | stop + service Disabled | update scans, Delivery Optimization (HTTP-only mode), Superfetch prefetch gone |
| WaaSMedicSvc | registry-only Start=4 (Set-Service refuses; protected) | the "Update Medic" that silently re-enables wuauserv |
| Update tasks (15) | official API as ADMIN for 4, **as SYSTEM for the protected 11** | Schedule Scan, PerformRemediation, Scheduled Start etc. |
| Policies | NoAutoUpdate=1, DODownloadMode=0 | no auto-update, DO HTTP-only (no peering) |
| GameDVR | HKCU GameConfigStore/GameDVR | no background capture hook |
| VBS / HVCI / Credential Guard | DeviceGuard + HypervisorEnforcedCodeIntegrity + Lsa registry flags | hypervisor unloaded from kernel path (3-15% better 1% lows in CPU-bound games). **REBOOT required.** Managed by the separate `vbs-off`/`vbs-on` toggle — see below. |

Untouched on purpose: UsoSvc (idles once its tasks are off; fighting a
protected service invites servicing-stack repair churn), Spooler, Xbox
services (idle), OneDrive, Defender real-time protection.

## Protected-task mechanism (for maintainers)

`UpdateOrchestrator` / `WindowsUpdate` / `WaaSMedic` task definitions
are ACL'd SYSTEM-only (`A;;FA;;;SY`), Administrators get read+execute:
`Disable-ScheduledTask` as admin fails with Access Denied, and raw
`TaskCache` registry edits are ignored by the running scheduler. The
script therefore runs the SAME official API as SYSTEM through a
temporary scheduled task (`schtasks /RU SYSTEM`, created → run →
deleted). No third-party tools, no ACL hacking, no cache divergence.

## Maintenance cadence

Monthly (patch Tuesday-ish): run `enable`, let Windows Update install
everything (Defender definitions included), optionally tweak exclusions,
then `disable` again. This is the only supported way — see research
below. Skipping a month is fine; skipping indefinitely is a security
trade-off the owner has explicitly accepted.

## Research findings (validated against the live system)

- **WaaSMedic + CBS self-healing**: WaaSMedic's PerformRemediation task
  and CBS (during monthly LCU/SSU processing) re-enable disabled update
  services and restore TrustedInstaller ACLs. ACL stripping (AtlasOS
  style) breaks servicing with 0x80070005 — not used here. Since ALL
  update tasks + services are disabled, nothing can install an LCU that
  would trigger CBS restoration; the monthly cycle above is the
  persistence plan.
- **Delivery Optimization**: consumer Windows 11 defaults to Mode 1
  (LAN-only peering), NOT internet uploads. DODownloadMode=0 stops all
  peering (port 7680 closed) but keeps HTTP downloads and DoSvc running
  as the Store/WU engine.
- **VBS/HVCI**: measured 3-15% 1%-lows improvement in CPU-bound titles
  when off (Microsoft's own guidance acknowledges the overhead). Owner
  has opted out of Windows-side hardening; `vbs-on` restores the exact
  prior flags.
- **What actually requires VBS / a hypervisor** (researched before
  making VBS a separate toggle):
  - Valorant (Riot Vanguard) enforces VBS on Windows 10 — error
    **VAN 9005**; on Windows 11 it instead requires TPM 2.0 + Secure
    Boot (**VAN 9001/9003**), which this script never touches. So:
    yes, one major title can demand VBS — hence the separate toggle.
  - CoD (Ricochet) and EA Javelin (Battlefield 6) require **Secure
    Boot** — firmware, unrelated to VBS.
  - WSL2 / Docker / Hyper-V / Windows Sandbox need **Virtual Machine
    Platform + firmware virtualization**, NOT VBS — all keep working
    with VBS off (Microsoft docs: VMP is the dependency).
  - No game *performance* feature needs VBS; only anti-cheat policy.

## Known quirks

- **Defender WMI provider broken on this machine** (`Get-MpPreference` →
  "Provider load failure", machine-wide incl. SYSTEM context). Exclusions
  can't be set via cmdlets. If wanted: use the Windows Security UI
  (Virus & threat protection → Exclusions → add `C:\Games`), or repair
  WMI (`winmgmt /resetrepository` — invasive, breaks other WMI
  consumers' state).
- VBS disable needs a reboot; `status` flags "REBOOT pending" while the
  registry says off but Win32_DeviceGuard still reports running.
