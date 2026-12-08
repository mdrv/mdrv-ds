# Dead ends — everything that did not work

Date: 2026-09-05. Do not re-try blind. Companion: [00-overview.md](00-overview.md).

1. **Virtualizing the pad (ViGEm/HidHide)** — rejected at design time:
   FF16 must see a genuine DualSense or audio-haptics and adaptive
   triggers die. Everything since avoids emulation by construction.

2. **Zero-padded HID writes (547 B) over BT** — hidclass reports the
   padded byte count for BT collections, which panics `write_all`
   (`range start 547 out of range for slice of length 78`). Initially
   "fixed" by padding to OutputReportByteLength; later found exact-size
   `write()` works fine and avoids transmitting oversized reports at all.
   The padding itself was never proven harmful — the panic was real, the
   corruption theory was not.

3. **CRC-less keep-alive 0x31 over BT** — genuinely disruptive to the
   pad's input stream (buttons misbehaving in-game). All BT outputs must
   carry the CRC-32 (seed 0xA2). Fixed; keep this rule.

4. **VB-CABLE render-endpoint loopback** — delivers exactly one stale
   silent 480-frame packet, then endless `GetBuffer` failures
   (`AUDCLNT_E_OUT_OF_ORDER` spiral in the hand-rolled client). Capture
   from **CABLE Output** (the cable's capture endpoint) instead. A
   loopback retry loop with no escape hatch also pegged a CPU core and
   hung the sink join — capture threads need error budgets and stop-flag
   checks in every loop.

5. **Hand-rolled WASAPI COM FFI** — worked for enumeration and init, then
   tripped on `IAudioCaptureClient::ReleaseBuffer` semantics
   (`AUDCLNT_E_INVALID_SIZE` where the docs say the method has no such
   error) and `Start()` failing with `AUDCLNT_E_EVENTHANDLE_NOT_SET`
   (event-driven flag without a handle). Replaced wholesale with the
   `wasapi` crate. Lesson: COM-by-hand is a time sink; use the crate.

6. **audiopus_sys without CMake on PATH** — its "static" feature builds
   libopus via CMake; VS Build Tools ships CMake but not on PATH. Fix:
   put `...Common7\IDE\CommonExtensions\Microsoft\CMake\{CMake\bin,Ninja}`
   on PATH (also persisted in the user PATH).

7. **INIT 0x32 over BTHENUM** — sent by default in early tone tests (vds
   parity). Never proven necessary or harmful on Windows; the real
   ghost-input cause turned out to be r[4]=0xFF (see
   [10-bt-audio-bthenum.md](10-bt-audio-bthenum.md) §4). INIT remains
   available (`bt tone` sends it; `--no-init` skips) but is unverified.

8. **BT trigger offsets at bytes 12/13** — the costliest misparse of the
   session: those bytes are a **firmware timestamp** (sawtooth on [12],
   carry counter on [13]) and ramping them as "R2" produced phantom
   trigger sweeps that derailed the ghost-input investigation for a day.
   Correct layout per the Linux proxy's `layout_for`: trig0=6.
   Corollary: **always dump raw hex before trusting a parser.**

9. **"The pad firmware is corrupted" theory** — after ghosts persisted
   across daemon-stop and game-close, this was the working theory; even
   power-cycle "didn't help" (it did — the observation tool was broken,
   see #8). The pad was fine; the diagnostic was lying. Two lessons:
   (a) validate instruments before validating theories, (b) recurring
   *identical* byte values across power cycles are a parser bug until
   proven otherwise.

10. **`buttons --raw` misclassification of stick resting offsets** —
    filtering "non-neutral" with a ±0.03 tolerance flagged the pad's
    natural LY≈+0.05 rest as anomalies. Tighten tolerance or compare
    against a captured baseline.

11. **0x35 ladder tone on the speaker route** — silent (jack route
    worked). The fuller 0x36 combined shape engages the audio path on
    this firmware everywhere. The tone remains useful for jack + rate
    experiments; use 0x36 for real audio.

12. **Probe subcommand arg parsing** — `args.first()` instead of
    `args.get(1)` made `bt audio probe` silently run the full sink (with
    pad writes). Off-by-one in CLI dispatch; now guarded.

13. **Interleaving `write_all` on the shim's NtReadFile path** — not
    applicable (read-only transform), but noted while auditing: the shim
    must never write to the pad; it only rewrites read buffers in place.

14. **Em-dash in a .ps1 saved BOM-less** — PowerShell 5.1 read it as
    ANSI, string literals broke, whole script unparseable. Keep .ps1
    files pure ASCII.

15. **Volume bytes in the USB heartbeat** — the pad's FL/FR amp register
    is SHARED with the Windows mixer (UAC feature unit maps onto it).
    Re-asserting `[usb] volume` every 2 s stomped the user's mixer
    setting right after they set it: "loud while dragging the slider,
    quiet again after." Symptom signature of a two-writer race over one
    register. Fix: heartbeat carries path bits only; the mixer owns
    runtime loudness, `[usb] volume` is an engage-time default. Also:
    the register is cube-law in perceived loudness (byte 50/100 ≈ 10%),
    so percent must map through `127*cbrt(pct/100)` — a linear byte is
    NOT half loudness.

16. **BT jack-detect at byte 56** — the Linux repo's doc-50 §5 graveyard
    claimed another victim on Windows: their frames start with the `A1`
    HIDP prefix (jack at 56), BTHENUM frames do not — everything shifts
    down one (jack at 55, corroborated by the BT stick map: common block
    at frame `[2]`). Reading 56 (a constant `00`) makes the pad look
    permanently unplugged: auto-route stuck on speaker forever. Rule:
    when porting Linux byte offsets to BTHENUM, subtract the A1.

17. **wasapi crate `include_tree` semantics** — the docs say the
    opposite of the code: `false` selects EXCLUDE_TARGET_PROCESS_TREE
    (capture everything EXCEPT the target — guaranteed silence), `true`
    is INCLUDE. Symptom: process loopback delivers 48k frames of perfect
    zeros while the target audibly plays. Verify with a known player
    before debugging anything else.

18. **Silence vs death on capture channels** — when the game process
    exits, the process-loopback channel just goes quiet; a sink that
    treats "no packets" as "idle" keeps streaming silence for its whole
    budget and never re-targets the relaunched game's pid. Distinguish
    `TryRecvError::Empty` (idle) from `Disconnected` (source dead) and
    end the stream on the latter.

19. **"CABLE In 16ch" is not 4ch out of the box** — the 16-channel
    cable's shared-mix DEFAULT FORMAT is 2 ch; the game's quad stream
    folds into it and ch3/4 (haptics) are lost before any capture sees
    them. The name describes the driver's maximum, not the active mix —
    raise the default format in the endpoint's Advanced properties, then
    relaunch the game (AudioClient is one-shot). `devices` verb prints
    the live mix channel counts.

20. **Gesture thresholds vs accumulated path length** — a long-press
    right click kept turning into a drag because the "did the finger
    move" check summed |delta| over the WHOLE touch: sensor noise while
    holding still accumulates and crosses any threshold given time.
    Threshold decisions during a press must use displacement FROM THE
    PRESS POSITION (Euclidean, re-anchored at press start), not path
    length. Same discipline as jack-detect debouncing: pick the right
    metric or the gesture lies.

21. **Windows timer granularity (~15.6 ms)** — `sleep(10 ms)` actually
    sleeps ~15.6 ms unless the process holds `timeBeginPeriod(1)`. An
    audio feed loop draining a 20 ms capture buffer every "10 ms"
    therefore overflowed it every pass: periodic crackles, exactly one
    per second per the arithmetic. Any loop pacing audio must either
    hold the 1 ms resolution or tolerate the overshoot by design.

22. **Multiple daemon instances** — two daemons on one pad = interleaved
    0x36 writers: doubled/echoing audio, colliding keep-alives, flaky
    input. The strays evaded the old `Get-Process mdrv-ds-daemon` guard
    because they ran under a different exe name (target-path builds).
    Fix: a named mutex (`Local\mdrv-ds-windows-daemon`, flock
    equivalent) — name-based, kernel-released on death — plus killing
    ALL `mdrv-ds-*` processes when state gets weird. Diagnose by
    counting processes, not by reading logs (multi-writer logs interleave
    into garbage).

23. **ForwardRender dropped in a match arm** — `Ok(Some(f)) =>
    println!(f.describe)` compiled fine and destroyed the render thread
    at the end of the arm: `forward` stayed None forever, the pad always
    played, JA11 stayed silent, and NO error existed anywhere. The
    heartbeat instrumentation (`fwd_on=false` with forward "engaged")
    exposed it. Lesson: a match arm that binds a resource must use it or
    store it; and when a feature silently does nothing, print its state
    periodically instead of re-reading the code hoping to spot it.

24. **Protected scheduled tasks (UpdateOrchestrator/WaaSMedic etc.)** —
    three approaches fail before the working one: (a) the task
    definitions are SYSTEM-only (`A;;FA;;;SY`, admins read+execute), so
    `Disable-ScheduledTask` as admin dies with Access Denied; (b) raw
    TaskCache registry edits (Tree `Index=4`) stick on disk but the
    running scheduler ignores them - state stays Ready; (c) ownership
    takeovers invite CBS/servicing to restore ACLs later. The working,
    tool-free pattern: run the SAME official API as SYSTEM via a
    throwaway scheduled task (`schtasks /Create /RU SYSTEM` -> run ->
    delete). No ACL hacking, no cache divergence. Live-tested
    (disabled 11 protected tasks this way; see
    [60-gaming-tune.md](60-gaming-tune.md)).

25. **Disabled is not inert: WSearch resurrection** — WSearch showed
    Start=4 (Disabled) yet SearchIndexer + 4x SearchFilterHost were
    back 30 minutes after a clean disable+stop. Three resurrection
    paths, each needing its own defense: (a) `SearchIndexer.exe
    /Embedding` is a DCOM COM server - COM activation launches it
    regardless of the service's start type; the launcher here was the
    `\Microsoft\Windows\Shell\IndexerAutomaticMaintenance` task during
    idle Automatic Maintenance (a Search task OUTSIDE the usual paths
    one thinks to disable); (b) WSearch ships with SCM failure-actions
    RESTART x5, so a force-killed tree looks like a crash and gets
    restarted (note: `sc failure <svc> actions=` with an empty list
    silently no-ops - delete the `FailureActions` registry value
    instead); (c) killing children without cleanly stopping the service
    first is what arms (b). Working recipe: Stop-Service FIRST (clean
    stop, no failure registered), then kill stragglers, then clear
    failure actions, then disable the maintenance task. General
    lesson: "service disabled" only blocks SCM-initiated starts, not
    COM activation, recovery actions, or maintenance tasks that enable
    around it. Verify resurrection is actually dead by waiting an idle
    period or forcing one (see [60-gaming-tune.md](60-gaming-tune.md)).

26. **`git add -A` before `.gitignore` existed** — the initial commit
    (made before the ignore file) captured the entire cargo `target/`
    tree: 1174 objects, 108.88 MiB pushed to GitHub for a source repo
    whose real content is ~160 KiB. Fix that worked:
    `git filter-branch -f --index-filter 'git rm -rq --cached
    --ignore-unmatch target' --prune-empty -- --all`, then delete
    `refs/original/*`, `reflog expire --expire=now --all`,
    `git gc --prune=now --aggressive`, then `push --force`. Local pack
    went 108.82 MiB -> 162.04 KiB. GitHub's reported repo size lags
    (their GC is async) but new clones only receive the small pack.
    Lesson: the FIRST commit must already carry .gitignore, or history
    rewrites are the only cure.

## Confirmed-good (for contrast)

- Exact-size `write()` reports + CRC + recovery bursts + 0xFE control
  TLV: clean input AND working audio simultaneously (validated in-game).
- `wasapi` crate + CABLE Output capture; `audiopus_sys` static build.
- IAT hooking with kernel32 + ntdll!NtReadFile coverage (see
  [30-shim-and-input.md](30-shim-and-input.md)).
