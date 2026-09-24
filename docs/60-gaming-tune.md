# 60 - Windows host gaming tune

This machine doubles as a gaming rig, and Windows' own background work
(indexing, update scans, P2P delivery, prefetch, VBS) was causing
in-game lag spikes and stutter. This doc records what was researched,
what is disabled on this host, and how to undo it — future agents
**must know** that Windows Update and VBS are intentionally off here,
or they will "helpfully" re-enable them.

The tooling lives IN THIS REPO at `tools/gaming-tune\` (`gaming-tune.ps1`
+ its README; `gaming-tune-state.json` = the revert snapshot, which is
machine-local runtime state and gitignored — do not commit it).

```
powershell -ExecutionPolicy Bypass -File C:\Users\Administrator\Documents\win-gaming-tune\gaming-tune.ps1 -Action disable  # apply
... -Action status    # dry-run: lists every managed item + what is still active
... -Action enable    # revert
```

## 1. Semantics (decided by the owner)

- `disable` snapshots the exact state of every managed item **the first
  time** it runs; re-runs never overwrite the snapshot.
- `enable` restores that exact pre-disable state. Items the owner had
  ALREADY disabled themselves (DiagTrack, MapsBroker on this box) stay
  disabled. Enable is a no-op without a snapshot — it never applies
  "Windows defaults", never force-enables anything.

## 2. What is disabled on this host (as of 2026-09-24)

| Item | Why it lagged | How it's off |
| --- | --- | --- |
| WSearch | SearchIndexer + 4x SearchFilterHost + SearchProtocolHost actively churning | service Disabled **+ SCM failure-actions cleared (was RESTART x5)** **+ \Microsoft\Windows\Shell\IndexerAutomaticMaintenance task disabled** — see dead-ends #25: the indexer is a DCOM server (`/Embedding`) and came back once via idle maintenance until all three paths were closed |
| wuauserv | update scan wakes | service Disabled |
| DoSvc (Delivery Optimization) | running constantly; P2P engine | service Disabled + `DODownloadMode=0` (HTTP-only, no peering, port 7680 closed) |
| SysMain (Superfetch) | background prefetch I/O | service Disabled |
| WaaSMedicSvc | the "Update Medic" — silently re-enables wuauserv | registry Start=4 only (Set-Service refuses; protected) |
| 15 update tasks | Schedule Scan / PerformRemediation / Scheduled Start ... | official API as admin (4) and **as SYSTEM (11 protected)** |
| Auto-update policy | — | `NoAutoUpdate=1` |
| GameDVR | background capture hook | HKCU `GameConfigStore\GameDVR_Enabled=0`, `GameDVR\AppCaptureEnabled=0` |
| VBS / HVCI / Credential Guard | hypervisor in the kernel path (3-15% worse 1% lows, CPU-bound) | **SEPARATE toggle** `vbs-off` / `vbs-on` (own snapshot file, survives main cycles): `DeviceGuard\EnableVirtualizationBasedSecurity=0` + `...Scenarios\HypervisorEnforcedCodeIntegrity\Enabled=0` (+ LsaCfgFlags if present). **REBOOT required** — status flags "pending" until then |

Already-off before the tune (left off by design): DiagTrack (telemetry),
MapsBroker. Untouched on purpose: UsoSvc (idles once its tasks are off;
fighting a protected service invites servicing-stack churn), Spooler,
Xbox services (idle), OneDrive, Defender real-time protection,
Widgets (already off), GameBarPresenceWriter (never ran here).

## 3. Research findings that shaped the approach

- **SearchFilterHost is not a service** — it is a per-indexing-pass
  worker spawned by SearchIndexer (WSearch). Killing it buys ~nothing;
  disabling WSearch is the actual fix.
- **Windows Update is a stack**: wuauserv + UsoSvc + DoSvc + WaaSMedicSvc
  + ~15 scheduled tasks. Disabling only wuauserv does not stick:
  WaaSMedic's `PerformRemediation` repairs disabled update services/keys,
  and **CBS re-enables them + restores TrustedInstaller ACLs during any
  monthly LCU/SSU processing**. ACL-stripping builds (AtlasOS-style)
  break servicing with 0x80070005 — not used.
  **The persistence plan here**: everything update-ish is off, so no LCU
  can ever process (the trigger for CBS restoration is gone).
  Maintenance = monthly `enable` → let updates + Defender definitions
  install → `disable` again. Skipping months is the owner's accepted
  trade-off (the rig is a game console; real work happens on Arch).
- **Protected tasks are SYSTEM-only**: UpdateOrchestrator/WindowsUpdate/
  WaaSMedic task ACLs are `A;;FA;;;SY` — admins get read+execute, so
  `Disable-ScheduledTask` fails with Access Denied, and raw
  `TaskCache` registry pokes are ignored by the running scheduler (the
  Tree `Index=4` write sticks on disk but changes nothing). The working,
  tool-free mechanism: run the SAME API as SYSTEM via a throwaway
  scheduled task (`schtasks /Create /RU SYSTEM` → run → delete).
  Documented in dead-ends-style detail in win-gaming-tune\README.md.
- **Delivery Optimization**: consumer Win11 defaults to Mode 1 = LAN-only
  peering, NOT internet upload (the "it seeds torrents" fear is
  overstated). Mode 0 keeps HTTP downloads and the Store engine, kills
  peering entirely.
- **VBS/HVCI**: Microsoft's own guidance acknowledges gaming overhead;
  benchmarks put it at 3-15% of 1%-lows in CPU-bound titles. The owner
  explicitly opted out of Windows-side hardening; `vbs-on` restores the
  exact prior flags.
- **Why VBS is a separate toggle** (researched): Valorant's Vanguard
  *enforces* VBS on Windows 10 (error VAN 9005); on Windows 11 it wants
  TPM 2.0 + Secure Boot instead (VAN 9001/9003) — never touched by the
  script. CoD Ricochet and EA Javelin (BF6) require Secure Boot
  (firmware, unrelated). WSL2/Docker/Hyper-V/Sandbox depend on
  **Virtual Machine Platform + firmware virtualization**, not VBS —
  they keep working with VBS off. No game performance feature needs
  VBS; only anti-cheat policy. So: main `disable`/`enable` cycles leave
  VBS alone; the owner flips it per need with `vbs-off`/`vbs-on`.

## 4. Known quirks on this host

- **Defender WMI provider is broken machine-wide** (`Get-MpPreference`
  → "Provider load failure", in admin AND SYSTEM contexts). Defender
  exclusions (e.g. `C:\Games` to stop texture-streaming scans) could
  not be set via cmdlets. Options: Windows Security UI (different code
  path) or `winmgmt /resetrepository` (invasive — do not run casually).
- VBS-off only takes effect after a reboot; `status` shows "registry
  off, still running - REBOOT pending" in that window.
- After a major Windows feature update (if one is ever installed via the
  monthly cycle), re-run `status` — CBS may have restored task/service
  defaults; re-run `disable` to re-apply (snapshot semantics keep the
  original revert point).
- **Drift is real even without updates**: observed 2026-09-24 — the
  update stack opportunistically re-enabled its own `Schedule Scan` /
  `Schedule Scan Static Task` tasks within hours while everything was
  disabled. `status` catches exactly this; the workflow is "run status,
  if it flags items re-run disable". Expect to do this occasionally.

## 5. Relation to mdrv-ds

None of this touches the pad path: the daemon, its autostart scheduled
task (`mdrv-ds-windows daemon`), and HID traffic are independent of the
services above. The `timeBeginPeriod(1)` the daemon holds for its
lifetime is orthogonal to (and safe alongside) this tune.
