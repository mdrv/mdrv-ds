# mdrv-ds-windows — DualSense toolkit for FF16

Windows sibling of [mdrv-ds](E:\@\x\g\mdrv-ds) (Linux). FF16 is the only
Windows title: the pad must present as a **real DualSense** so its
**audio-haptics** and **adaptive triggers** keep working. Everything here
is identity-preserving by construction — no virtual pads, no HidHide, no
game byte patches.

## Documentation

Engineering docs live in [docs/](docs/) (Linux-repo style):

| Doc                                          | Topic                                                |
| -------------------------------------------- | ---------------------------------------------------- |
| [docs/00-overview.md](docs/00-overview.md)   | Architecture, deployed components, hard rules        |
| [docs/10-bt-audio-bthenum.md](docs/10-bt-audio-bthenum.md) | Native-BT audio: rate model, session discipline, the 0xFE fix |
| [docs/15-usb-jack-routing.md](docs/15-usb-jack-routing.md) | USB 3.5 mm jack routing: detect bit, engage/re-assert, sticky path |
| [docs/20-dead-ends.md](docs/20-dead-ends.md) | What failed and why (do not re-try blind)            |
| [docs/30-shim-and-input.md](docs/30-shim-and-input.md) | FF16 shim: IAT hooking traps, report layouts, selftest |
| [docs/40-calibration.md](docs/40-calibration.md) | Firmware stick calibration: NVS block, recipes, hardware record |

## What it does

| Feature                                                            | Status   |
| ------------------------------------------------------------------ | -------- |
| Radial inner+outer stick dead zone via in-game shim (USB + BT)     | working  |
| Firmware-level stick calibration (NVS finetune block 0x80/0x81)    | working  |
| Factory-value backup / restore + native 0x82 recalibration         | working  |
| PS-led chords (`[chords]`), masked from the game (shim)            | working  |
| PS swallow mode (`[ps] mode = 'swallow'`)                          | working  |
| Touchpad-as-mouse daemon + `mdrv:mouse-toggle` chord               | working  |
| Live tuning: `monitor` (sticks), `buttons` (buttons + sticks + triggers) | working |
| Idle keep-alive (zero-flag 0x02 output every 2 s, pad never sleeps)  | working  |
| End-to-end hook selftest (no game launch needed)                   | working  |

## Architecture

FF16 imports `hid.dll` and reads the DualSense directly through the raw
Windows HID stack. There are three cooperating pieces, all config-driven:

```
DualSense (unmodified, unhidden)
   │ input reports (USB 0x01 64 B / BT 0x31 78 B)
   ├──────────────────────────────────────────────────────────────┐
   ▼                                                              ▼
ffxvi.exe (IAT: CreateFileW/ReadFile/GetOverlappedResult)   mdrv-ds-windows daemon
   │                                                            │  reads the same
   ▼                                                            │  reports (shared HID)
mdrv-ds.asi shim:                                              │  - PS+button chords -> actions
   chord masking (until PS release)                            │  - touchpad -> cursor (SendInput)
   PS swallow                                                  │
   stick dead zone transform                                   │
   └─ everything else verbatim: haptics/adaptive triggers/     │
      feature reports untouched by construction                ▼
                                                            desktop
mdrv-ds-windows CLI: install/restore/status/monitor/selftest
                     calibrate status|dump|apply|restore|native|reboot
```

## Config

`%USERPROFILE%\.config\mdrv-ds\config.toml` (mirrors the Linux layout;
the shim also accepts `mdrv-ds.toml` next to the game exe as an override).
Restart FF16 / the daemon after changes.

```toml
[ps]
mode = 'pass'            # 'swallow' strips the PS bit from the game's reports

[chords]
# Button names: south|cross, east|circle, west|square, north|triangle,
#   l1, r1, l3, r3, l2, r2 (analog, fires past ~25%), share|create,
#   options|start, touchpad
# Actions: 'shell:<command>' or 'mdrv:mouse-toggle'
# touchpad = 'mdrv:mouse-toggle'

[input]
# Radial dead zone applied by the shim (fractions of throw)
enabled = true
inner_dz = 0.08
outer_dz = 0.04
curve = 1.0

[calibration]
# Firmware finetune block (12 u16 ADC values, see below). Applied only by
# `mdrv-ds-windows calibrate apply`. Back up first: `calibrate dump`.
# block = [750, 808, 674, 846, 3373, 3357, 3330, 3329, 2031, 2079, 1978, 2012]

[daemon]
margin = 24              # touchpad mouse active-area margin (pad pixels)
```

## Firmware-level stick calibration

The DualSense stores a per-stick ADC finetune block in NVS; the pad's own
firmware maps raw stick values through it in every report it emits. The
block is 12 x u16, order `LL LT RL RT LR LB RR RB LX LY RX RY`:

- left stick:  `LL` (x min) `LR` (x max), `LT` (y min) `LB` (y max), `LX` `LY` centers
- right stick: `RL` `RR`, `RT` `RB`, `RX` `RY`

(Verified against a live BDM pad: centers ~2000, bounds ~700-850 / ~3330-3373.)

Protocol (RE'd from dualshock-tools, same sequences the PS5 uses):
`0x80`/`0x81` = NVS command/status (unlock `[3,2,101,50,64,12]`, commit
`[3,1]`, reboot `[1,1]`, status `[3,3]`); finetune read `[12,2]`, write
`[12,1]+values`; native calibration via `0x82`/`0x83`.

Because the mapping is linear (bounds -> 0..255), firmware-side edits
shape the **range** (outer dead zone / full-deflection point) and center;
a flat inner dead zone is not expressible in the linear map — use the
shim `[input]` path for that. Both can coexist.

```powershell
.\mdrv-ds-windows.ps1 calibrate dump      # ALWAYS first: backup -> %USERPROFILE%\.config\mdrv-ds\calibration-backup.toml
# edit block = [...] in config.toml
.\mdrv-ds-windows.ps1 calibrate apply     # unlock -> write -> commit (prompts; --yes skips)
.\mdrv-ds-windows.ps1 calibrate restore   # write the dumped backup back
.\mdrv-ds-windows.ps1 calibrate native range   # guided Sony 0x82 range recalibration
.\mdrv-ds-windows.ps1 calibrate reboot    # apply pending state / clear pending-reboot
```

## Experimental: DualSense-over-Bluetooth transport (M1/M2)

Port of the mdrv-ds Linux BT dialect, isolated in `src/bt.rs` — nothing is
wired into the daemon/shim; all of it is opt-in via `bt` verbs. Goal:
native-BT outputs (rumble/adaptive triggers/lightbar), speaker/jack audio
and real (game-authored) haptics over BTHENUM, no dongle, no emulation.

```powershell
.\mdrv-ds-windows.ps1 bt info                 # pad + detected transport
.\mdrv-ds-windows.ps1 bt lightbar 80 40 200    # M1: output path + state offsets
.\mdrv-ds-windows.ps1 bt rumble 120 60
.\mdrv-ds-windows.ps1 bt trigger resistance 3 6
.\mdrv-ds-windows.ps1 bt trigger off
.\mdrv-ds-windows.ps1 bt volume 0x64           # jack volume unlock (needed pre-audio)
.\mdrv-ds-windows.ps1 bt bench 30              # M2: 0x36 streaming, write-latency stats
```

Over USB the same verbs emit the `0x02` (48 B) twin — state offsets can be
validated without pairing. Over BT they emit the 78 B `0x31` dialect with
seq nibble + CRC-32 (seed `0xA2`), byte-identical to mdrv-ds.

BT test procedure: hold **PS + Create** until the light bar flashes → pair
"DualSense Wireless Controller" in Windows BT settings → `bt info` should
print `[bluetooth]` → run the verbs. `bt bench` streams 398 B 0x36 frames
at the 10.667 ms cadence and reports write-latency min/avg/p95/max plus
late frames — the number that decides whether native-BT audio is viable
through hidclass/BTHPORT.

**Hazard (learned the hard way):** a 0x36 stream that stops abruptly with
the audio-sections-enable flag set can wedge the pad's input path (held
buttons drop in-game) until the pad is power-cycled (hold PS ~10 s, PS to
reconnect). `bt bench` now ends with a recovery burst of valid idle 0x31
reports, and `bt recover` does it on demand — but never fire 0x36 traffic
at a pad someone is playing on. Keep-alive reports must carry a valid CRC.

**Ghost-input root cause (solved):** the 0x36 control TLV byte r[4]=0xFF
("audio sections enable, mic included" — vdsd parity) makes the pad emit
ONE echo/mic-uplink frame per 0x36 report (~94/s) on the interrupt
channel; BTHENUM delivers those to every reader, and FF16 parsed them as
phantom buttons (held d-pad up etc.), correlating exactly with audio
playback. Setting r[4]=0xFE (the 0x35 ladder value — `[bt] no_mic = true`,
the default, or `bt audio --no-mic`) suppresses the echo stream entirely
with zero audio penalty; the tradeoff is no mic uplink. The shim
additionally neutralizes any non-input frame (`[1] & 0x0F != 0x01` over
BT) as defense in depth. BT input layout is `stick0=2, btn0=9, trig0=6`
(L2@6, R2@7) — the trailing bytes are a firmware timestamp, NOT triggers.

Roadmap: M1 outputs ✅ validated over BT · M2 bench ✅ (0 errors, ~0.6 ms
avg writes) · **M3 audio sink ✅ validated on BOTH routes** (jack and
forced internal speaker — `--speaker` plays through the speaker even with
a headset plugged, mirroring the Linux `speaker = true` force route;
music at exact 93.75 fps, 0 drops) · R1/R2 real game-authored haptics
(FF16 quad stream: named-endpoint or process-loopback capture + shopper
patch) pending. Known quirk: `0x35` ladder tones engage the jack route
but stayed silent on the speaker route; the `0x36` combined shape works
everywhere — prefer it.

**M3 requires a render/capture target on the host** (this machine has no
other audio device): install VB-CABLE, set **CABLE Input** as the default
output, and mdrv-ds-windows captures from the **CABLE Output** capture
endpoint (loopback of the virtual render endpoint does NOT deliver
packets — known VB-CABLE behavior; WASAPI handled via the `wasapi` crate).

```powershell
.\mdrv-ds-windows.ps1 bt audio probe                  # capture-side check (no pad writes)
.\mdrv-ds-windows.ps1 bt tone --jack --volume 127 --seconds 8   # Phase-1 tone (INIT+unlock+0x35)
.\mdrv-ds-windows.ps1 bt audio --jack --seconds 60    # system audio -> pad
# options: --speaker            route to the internal speaker instead
#          --volume 0x64        headphone/speaker volume byte
#          --bitrate 160000     Opus CBR (multiples of 800, max 160000)
```

Continuous wireless audio via the daemon (EXPERIMENTAL, config-gated):

```toml
[bt]
audio = true    # default false
jack = true
volume = 100
bitrate = 160000
```

Hazard: killing the daemon (or Ctrl+C-ing `bt audio`) mid-stream skips the
recovery burst and can wedge the pad's input until it is power-cycled —
prefer letting `--seconds` elapse; the daemon's hourly slices re-arm
recovery automatically.

## Chords + touchpad mouse

```powershell
.\mdrv-ds-windows.ps1 daemon-start        # resident; chords + touchpad mouse
.\mdrv-ds-windows.ps1 mouse toggle        # or bind touchpad = 'mdrv:mouse-toggle'
.\mdrv-ds-windows.ps1 buttons             # verify the button map live
.\mdrv-ds-windows.ps1 daemon-stop
```

The daemon reads the pad's reports concurrently with FF16 (HID broadcasts
to all open handles) and runs the **keep-alive writer**: a zero-flag 0x02
output report every 2 s (no valid bits set — a no-op state that never
fights FF16's rumble/lightbar), mirroring the Linux proxy's zero-flag
0x31 keep-alive. Without host output traffic a cabled DualSense powers
down after a few minutes and input reads block — `monitor`/`buttons`/
`selftest` spawn their own keep-alive too, so they work standalone. Actions fire from the daemon; the shim masks the
chord-involved buttons from the game's copy until PS is released
(mdrv-ds swallow semantics), so PS+R3 mid-fight never toggles lock-on.
`l2`/`r2` chords fire past ~25% press (0x40) with 0x30 release hysteresis,
same thresholds as the Linux proxy.

## Build & run

```powershell
.\mdrv-ds-windows.ps1 build      # cargo build --release + install shim
.\mdrv-ds-windows.ps1 status
.\mdrv-ds-windows.ps1 restore    # remove shim (config kept)
```

Install = copy `mdrv_ds.dll` as `mdrv-ds.asi` into the FF16 dir (loaded by
the Ultimate ASI loader already present for FFXVIFix). No drivers, no
services, no admin. Requires the shim only for dead zone + chord masking +
PS swallow; the daemon and `calibrate` work without any game files.

## Manual test guide

1. `status` — pad (input 64 B), loader, shim, config, chords, mouse state.
2. `selftest` — stages the game's ASI loader + shim in a scratch dir,
   reads 300 real frames through the hooked path with the identity config:
   `PASS (reads=300 identity-mismatches=0 hook-transforms=300)` plus a
   diag line (`kernel32-patched`, `ntdll-patched`, `tracked-handles`,
   per-hook fired flags).
3. `buttons` — hold PS / press R3 / etc.; names must match. USB verified;
   BT marked experimental (`buttons --bt`).
4. `monitor` — raw vs dead-zoned sticks while tuning `[input]`.
5. `calibrate dump` → edit → `calibrate apply` → check sticks in `monitor`
   or `buttons` (values change at the source now); `calibrate restore`
   reverts. FF16 haptics/triggers must behave exactly as before.
6. `daemon` + `mouse on` — touchpad moves the cursor; PS+R3 (per config)
   toggles; in FF16 the chord press is invisible to the game.
7. DbgView shows shim traces (`IAT patched kernel32=6/6 hid=1/1`,
   config path, chord fires).

## Known limitations

- Hooking is IAT-only (exe import table), now covering kernel32
  (`ReadFile`/`CreateFileW`/`GetOverlappedResult`/`CloseHandle`),
  **ntdll `NtReadFile`** (modern runtimes — Rust std included — read files
  via ntdll directly, bypassing kernel32), and hid.dll
  (`HidD_GetInputReport`). The selftest diag prints per-hook activity; if a
  future game patch resolves input APIs dynamically, the counters reveal
  it (fallback: inline hooks via retour).
- `NtReadFile` transforms only synchronously-completing reads (STATUS 0);
  genuinely async (overlapped/pending) reads are covered via the
  `ReadFile`/`GetOverlappedResult` path instead. `ReadFileEx` (alerted
  IO) is not covered.
- Config is read once per game launch (shim) / daemon start.
- BT button offsets experimental; USB verified. FF16 haptics are USB-only
  anyway — use the cable.

## Files

| File                         | Purpose                                             |
| ---------------------------- | --------------------------------------------------- |
| `src/asi.rs`                 | DllMain, IAT hooks, handle tracking, transform tap  |
| `src/chords.rs`              | PS-led chord engine (fire + mask semantics)         |
| `src/buttons.rs`             | USB/BT button maps, touch decode, masking helpers   |
| `src/calibration.rs`         | NVS finetune + native 0x82 calibration protocol     |
| `src/deadzone.rs`            | Radial inner/outer math + report shape dispatch     |
| `src/mouse.rs`               | SendInput absolute cursor (virtual desktop)         |
| `src/pad.rs`                 | SetupDi/HidD pad enumeration (gamepad collection)   |
| `src/config.rs`              | TOML schema, Linux-parity config resolution         |
| `src/ffi.rs`                 | Raw Windows FFI (kernel32/setupapi/hid/user32)      |
| `src/bin/mdrv-ds-windows.rs` | CLI (status/install/daemon/mouse/calibrate/...)     |
| `mdrv-ds-windows.ps1`        | PowerShell wrapper (build/daemon-start/...)         |
