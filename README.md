# mdrv-ds-windows — DualSense toolkit for FF16

Windows sibling of `mdrv-ds` (Linux, `E:\@\x\g\mdrv-ds`). FF16 is the only
Windows title: the pad must present as a **real DualSense** so its
**audio-haptics** and **adaptive triggers** keep working. Everything here
is identity-preserving by construction — no virtual pads, no HidHide, no
game byte patches.

## Documentation

Engineering docs live in [docs/](docs/) (Linux-repo style):

| Doc                                                        | Topic                                                              |
| ---------------------------------------------------------- | ------------------------------------------------------------------ |
| [docs/00-overview.md](docs/00-overview.md)                 | Architecture, deployed components, hard rules                      |
| [docs/10-bt-audio-bthenum.md](docs/10-bt-audio-bthenum.md) | Native-BT audio: rate model, session discipline, the 0xFE fix      |
| [docs/15-usb-jack-routing.md](docs/15-usb-jack-routing.md) | USB 3.5 mm jack routing: detect bit, engage/re-assert, sticky path |
| [docs/20-dead-ends.md](docs/20-dead-ends.md)               | What failed and why (do not re-try blind)                          |
| [docs/30-shim-and-input.md](docs/30-shim-and-input.md)     | FF16 shim: IAT hooking traps, report layouts, selftest             |
| [docs/40-calibration.md](docs/40-calibration.md)           | Firmware stick calibration: NVS block, recipes, hardware record    |
| [docs/60-gaming-tune.md](docs/60-gaming-tune.md)           | Host-side background-process tune (update/search/VBS off) - do not revert "helpfully" |
| [docs/70-gui.md](docs/70-gui.md)                           | Tray GUI over the daemon control pipe (nsh fork, protocol v1)       |

## What it does

| Feature                                                                  | Status  |
| ------------------------------------------------------------------------ | ------- |
| Radial inner+outer stick dead zone via in-game shim (USB + BT)           | working |
| Firmware-level stick calibration (NVS finetune block 0x80/0x81)          | working |
| Factory-value backup / restore + native 0x82 recalibration               | working |
| PS-led chords (`[chords]`), masked from the game (shim)                  | working |
| PS swallow mode (`[ps] mode = 'swallow'`)                                | working |
| Touchpad-as-mouse: relative mode + clicks (daemon)                       | working |
| USB 3.5 mm jack routing (auto/forced, volume, mixer ownership)           | working |
| Bluetooth speaker/jack audio (music) with live volume/route tuning       | working |
| **Bluetooth REAL haptics from the game's quad stream (RL/RR)**           | working |
| Audio diagnostics: `devices`, `loopback-probe`, `bt audio probe`         | working |
| Live tuning: `monitor` (sticks), `buttons` (buttons + sticks + triggers) | working |
| Idle keep-alive (zero-flag output every 2 s, pad never sleeps)           | working |
| End-to-end hook selftest (no game launch needed)                         | working |

## Architecture

FF16 imports `hid.dll` and reads the DualSense directly through the raw
Windows HID stack. There are three cooperating pieces, all config-driven:

```
DualSense (unmodified, unhidden)
    │ input reports (USB 0x01 64 B / BT 0x31 78 B)   ◄─ output reports ─►
    ├───────────────────────────────────────────────────────┐   │
    ▼                                                       ▼   │
 ffxvi.exe (IAT: CreateFileW/ReadFile/WriteFile/GetOverlappedResult/NtReadFile)
    │                                                            │
    ▼                                                            │
 mdrv-ds.asi shim:                                        mdrv-ds-windows daemon
    chord masking (until PS release)                        │ reads same reports (shared HID)
    PS swallow                                              │  - PS+button chords -> actions
    stick dead zone transform                               │  - touchpad -> cursor (SendInput)
    BT inter-frame neutralizer                              │  - jack-detect latch (feeds routing)
    sticky path on the game's 0x02 writes                   │  - USB routing engage/re-assert writer
    └─ everything else verbatim: adaptive triggers/         │  - BT audio sink: process loopback
       feature reports untouched by construction            │    of ffxvi.exe (4 ch) -> resample 45k
                                                            │    -> Opus + RL/RR -> haptics TLV
                                                            │    -> 0x36 reports -> pad
                                                            ▼
 mdrv-ds-windows CLI: install/restore/status/monitor/selftest/devices/loopback-probe
                      calibrate status|dump|apply|restore|native|reboot
                      bt info|lightbar|rumble|trigger|volume|bench|tone|audio|recover
```

## Config

`%APPDATA%\mdrv-ds\config.toml` (Windows Roaming profile;
the shim also accepts `mdrv-ds.toml` next to the game exe as an override).
Shim-side keys (`[ps]`/`[chords]`/`[input]`) are read once per game
launch; daemon-side audio keys (`[usb]`/`[bt]` volume, curve, route,
haptic_gain) **hot-reload within ~2 s** — just save the file.

```toml
[ps]
mode = "pass" # 'swallow' strips the PS bit from the game's reports

[chords]
# Button names: south|cross, east|circle, west|square, north|triangle,
#   l1, r1, l3, r3, l2, r2 (analog, fires past ~25%), share|create,
#   options|start, touchpad
# Actions: 'shell:<command>', 'mdrv:mouse-toggle', built-in combos
#   ('mdrv:snip' = Win+Shift+S, 'mdrv:shot-full', 'mdrv:clip-save',
#   'mdrv:rec', 'mdrv:vol-up', 'mdrv:mute', 'mdrv:play', ...), any
#   combo: 'keys:win+alt+g', or the daemon's own PS5-style capture:
#   'mdrv:shot' = instant full-screen PNG (+ shutter click + GUI toast),
#   folder/sound under [capture] below. 'mdrv:dantetl-overlay' and
#   'mdrv:dantetl-capture' drive the DanteTL overlay app directly over
#   its local pipe (show/hide overlay, start/stop capture).
# share = 'mdrv:shot'
# west = 'mdrv:dantetl-overlay'
# touchpad = 'mdrv:mouse-toggle'

[capture]
# 'mdrv:shot' options: 'dir' empty = %USERPROFILE%\Pictures\Screenshots;
# 'sound' = synthesized camera shutter click on the default output
# device; 'sound_file' = your own wav instead (full path).
dir = ''
sound = true
sound_file = ''

[input]
# Radial dead zone applied by the shim (fractions of throw). Set
# outer_dz = 0 when using firmware outer saturation (docs/40).
enabled = true
inner_dz = 0.08
outer_dz = 0.04
curve = 1.0

[calibration]
# Firmware finetune block (12 u16 ADC values, see docs/40-calibration.md).
# Applied only by `calibrate apply`. Back up first: `calibrate dump`.
# block = [741, 826, 738, 853, 3342, 3315, 3279, 3326, 2031, 2079, 1978, 2012]

[daemon]
margin = 24 # touchpad mouse active-area margin (absolute mode)
# Touchpad gestures (touch_mode = 'relative', the default):
#   slide = move cursor   tap / short press = left click
#   press + move = drag   long press (or PS + press) = right click
touch_mode = "relative" # or 'absolute' (pad surface maps 1:1 to desktop)
touch_sens = 1.5 # relative gain (pad pixels -> cursor pixels)
tap_ms = 200 # max tap duration
long_ms = 450 # press duration that becomes a right click

[usb]
# USB transport: FF16's native UAC quad stream carries music + haptics;
# these shape the audible side only (haptics never pass that amp).
# RUNTIME loudness = the Windows mixer (persistent, haptics-safe);
# volume below is only the default written at plug-in moments.
volume = 100 # percent, perceptual curve: byte = 127*cbrt(p/100)
curve = "perceptual" # or 'linear' (raw byte semantics)
# route = 'auto'         # 'auto' (default, follows the 3.5 mm jack) | 'jack' | 'speaker'

[bt]
# Bluetooth transport: the daemon streams 0x36 reports (music + REAL
# haptics from the game's RL/RR channels via process loopback).
audio = true
volume = 30 # percent, perceptual curve; the ONLY loudness
# knob over BT (no mixer endpoint) — hot-reloads
route = "auto" # follows the 3.5 mm jack | 'jack' | 'speaker' — hot-reloads
haptics = true # RL/RR -> 0x36 haptics TLV (needs the quad recipe below)
haptic_gain = 1.0 # 1.0 = direct RL/RR average = "100%" — hot-reloads
bitrate = 160000
```

## Firmware-level stick calibration

The DualSense stores a per-stick ADC finetune block in NVS; the pad's own
firmware maps raw stick values through it in every report it emits. The
block is 12 x u16, order `LL LT RL RT LR LB RR RB LX LY RX RY` — **USB
only** (feature reports fail over BTHENUM). Recipes (outer-saturation
math), this pad's hardware record (ringless raw values + the
rings-mounted story) and gotchas live in
[docs/40-calibration.md](docs/40-calibration.md).

```powershell
.\mdrv-ds-windows.ps1 calibrate dump      # ALWAYS first: backup -> %APPDATA%\mdrv-ds\calibration-backup.toml
# edit block = [...] in config.toml
.\mdrv-ds-windows.ps1 calibrate apply     # unlock -> write -> commit (prompts; --yes skips)
.\mdrv-ds-windows.ps1 calibrate restore   # write the dumped backup back
.\mdrv-ds-windows.ps1 calibrate native range   # guided Sony 0x82 range recalibration
.\mdrv-ds-windows.ps1 calibrate reboot    # apply pending state / clear pending-reboot
.\mdrv-ds-windows.ps1 monitor             # verify: symmetric scale, full throw = +-1.00
```

Because the mapping is linear (bounds -> 0..255), firmware-side edits
shape the **range** (outer dead zone / full-deflection point) and center;
a flat inner dead zone is not expressible in the linear map — use the
shim `[input]` path for that. Both can coexist (set the shim `outer_dz`
to 0 when using firmware saturation). Note: byte 255 reads +0.992 under
the classic (v-128)/128 math — an encoding artifact, not lost range;
games treat 255 as full deflection; our `monitor`/`buttons` display the
symmetric (v-127.5)/127.5 scale so extremes show +-1.00.

## Bluetooth: music + REAL haptics, no dongle, no emulation

The Linux mdrv-ds BT dialect ported to BTHENUM. The pad pairs as a normal
BT HID device; outputs ride HID reports (seq nibble + CRC-32 seed `0xA2`),
audio is Opus CBR inside 0x36 combined reports at the 10.667 ms cadence
(45 kHz pad DAC; content resampled 48k→45k).

**The haptics recipe (real, game-authored — nothing synthesized):**

1. Windows default output → **"CABLE In 16ch"** (the 16-channel variant
   VB-CABLE installs), and raise its **default format to ≥ 4 channels**
   in the device's Advanced properties — the endpoint ships a 2ch shared
   mix and the game's quad stream folds into it otherwise.
2. Launch FF16 **after** that (RE Engine opens its AudioClient once per
   run). The game follows the default device and opens its quad stream
   there: ch1/2 music, ch3/4 haptics.
3. Daemon (`[bt] audio = true` + `haptics = true`) captures ffxvi.exe via
   **WASAPI process loopback** (4 ch — extra channels stay silent on
   stereo sources, no fake upmix), splits: music → Opus, RL/RR → averaged,
   box-filtered into the 64 s8 haptics TLV (~6 kHz) riding the same 0x36.

Diagnostics: `devices` (endpoint mix formats — the 2ch-vs-4ch check),
`loopback-probe <pid>` (per-channel energy of a process — proves whether
the quad survives), `bt audio probe` (CABLE capture health).

`[bt] route = 'auto'` follows the physical 3.5 mm jack (plug/unplug
switches jack ↔ pad speaker within a frame); `volume` scales only the
audible amp — haptics stay at 100% (`haptic_gain` adjusts them
independently). All hot-reload.

```powershell
.\mdrv-ds-windows.ps1 bt info                 # pad + detected transport
.\mdrv-ds-windows.ps1 bt lightbar 80 40 200    # outputs: state offsets, USB 0x02 / BT 0x31
.\mdrv-ds-windows.ps1 bt rumble 120 60
.\mdrv-ds-windows.ps1 bt trigger resistance 3 6
.\mdrv-ds-windows.ps1 bt volume 0x64           # jack volume unlock
.\mdrv-ds-windows.ps1 bt bench 30              # 0x36 streaming, write-latency stats
.\mdrv-ds-windows.ps1 bt tone --jack --seconds 8   # Phase-1 tone (INIT+unlock+0x35)
.\mdrv-ds-windows.ps1 bt audio --game --seconds 60 # manual sink: process loopback of ffxvi
.\mdrv-ds-windows.ps1 bt recover               # idle CRC'd 0x31 burst (post-kill first aid)
.\mdrv-ds-windows.ps1 devices                  # render endpoints + mix channel counts
.\mdrv-ds-windows.ps1 loopback-probe <pid> --seconds 30 --channels 4
```

**Forward to external speakers/DAC** (Linux `speaker_output = "forward"`
parity, works on BOTH transports): set `[bt] forward = true` +
`forward_device` (friendly-name substring, e.g. `'Q15'`; empty = Windows
default output). While the pad's jack is EMPTY the game's music renders
to that device and the pad carries only haptics; plug the jack and music
returns to the headset. Haptics are never affected (separate path on
both transports). Daemon restart to toggle the feature itself; the
endpoint buffer is per-transport: `[bt] forward_buffer_ms` and
`[usb] forward_buffer_ms` (lower = tighter sync, higher crackle risk
under load; the daemon holds a 1 ms system timer resolution so the
feed/render loops keep their timing).

**Launch matrix — the game picks its audio endpoint ONCE at launch
(RE Engine one-shot AudioClient):**

| Pad at FF16 launch | Windows default output must be | Result |
| --- | --- | --- |
| USB | "Wireless Controller" (the pad) | native quad: music + haptics on pad (+ forward split) |
| Bluetooth | "CABLE In 16ch", format 4 ch @ 48000 Hz | BT sink quad: music + haptics via 0x36 (+ forward split) |

Launching with the wrong default = no haptics (USB case) or no audio at
all (BT case) until relaunch. Mid-game transport switches also require
a relaunch. The forward path renders the game's ch1/2 to the external
device via process loopback (20 ms capture buffer, endpoint buffer
above, feed loop at 2 ms on the 1 ms timer); over USB the pad's music
amp is muted via the HID bytes while forwarding, and haptics ride the
native UAC channels untouched. Verify the split any time with
`loopback-probe <ffxvi-pid>` (ch1/2 music, ch3/4 haptics) and test the
render path without the game via `forward-test Q15 10`.

**Hazard (learned the hard way):** a 0x36 stream that stops abruptly with
the audio-sections-enable flag set can wedge the pad's input path (held
buttons drop in-game) until the pad is power-cycled (hold PS ~10 s, PS to
reconnect). Streams end with a recovery burst automatically; if you must
kill the daemon mid-stream, run `bt recover` immediately after. Never
fire 0x36 traffic at a pad someone is playing on. Keep-alive reports must
carry a valid CRC.

**Ghost-input root cause (solved):** the 0x36 control TLV byte r[4]=0xFF
("audio sections enable, mic included" — vdsd parity) makes the pad emit
ONE echo/mic-uplink frame per 0x36 report (~94/s) on the interrupt
channel; BTHENUM delivers those to every reader, and FF16 parsed them as
phantom buttons (held d-pad up etc.), correlating exactly with audio
playback. Setting r[4]=0xFE (the 0x35 ladder value — `[bt] no_mic = true`,
the default) suppresses the echo stream entirely with zero audio penalty;
the tradeoff is no mic uplink. The shim additionally neutralizes any
non-input frame (`[1] & 0x0F != 0x01` over BT) as defense in depth. BT
input layout is `stick0=2, btn0=9, trig0=6` (L2@6, R2@7) — the trailing
bytes are a firmware timestamp, NOT triggers. **BTHENUM frames carry no
`A1` HIDP prefix** — every Linux byte offset shifts down by one (the
jack-detect lives at 55, not 56; the stick map's `stick0=2` says the
same thing).

## Chords + touchpad mouse

```powershell
.\mdrv-ds-windows.ps1 daemon-start        # resident; chords + touchpad mouse
.\mdrv-ds-windows.ps1 mouse toggle        # or bind r3 = 'mdrv:mouse-toggle'
.\mdrv-ds-windows.ps1 buttons             # verify the button map live
.\mdrv-ds-windows.ps1 daemon-stop
```

Touchpad gestures (mouse mode on, `touch_mode = 'relative'` default):

| Gesture                         | Action                                   |
| ------------------------------- | ---------------------------------------- |
| slide finger                    | move cursor (relative, sub-pixel smooth) |
| quick surface tap / short press | left click (taps emit individually)      |
| physical press + move           | drag (left button held)                  |
| physical press held ~450 ms     | right click                              |
| **PS + press**                  | right click (one per press)              |

Keep `PS+touchpad` unbound in `[chords]` — it collides with the
PS+press right click; `PS+R3` is the mouse-mode toggle.

### PS+Share screenshots (PS5-style)

`share = 'mdrv:shot'` in `[chords]` makes PS+Share capture the whole
virtual desktop instantly — no capture dialog, exactly like the PS5's
Share button. The daemon saves a PNG (GDI+ ) to
`%USERPROFILE%\Pictures\Screenshots` (or `[capture] dir`), plays a
synthesized camera shutter click (`[capture] sound`, or your own wav via
`sound_file`), and the GUI shows a PS5-style card (`[capture]
toast_opacity`, `toast_pos`) with the file name. Variants: `mdrv:snip`
(Win+Shift+S region snip), `mdrv:shot-full` (Win+PrtScn, Windows' own
full-screen capture).

### Volume chords (hold-to-repeat)

`mdrv:vol-up` / `mdrv:vol-down` step the master volume and repeat while
held (defaults: 400 ms delay, then every 140 ms — Linux xkey repeat
semantics); `mdrv:mute` toggles mute. Every step raises a volume card in
the GUI (icon + percent, same `toast_pos` corner as the shot toast).
L2/R2 are analog: `[chords] trigger_threshold` (percent of full pull,
default 25) sets when a trigger chord fires, and any action can tune its
repeat with an `@delay/repeat` suffix, e.g. `mdrv:vol-down@300/120`.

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
same thresholds as the Linux proxy. While PS is held, the touch engine is
inert for movement (chords own the pad; no cursor wiggling mid-chord).

## Build & run

```powershell
.\mdrv-ds-windows.ps1 build      # cargo build --release + install shim
.\mdrv-ds-windows.ps1 status
.\mdrv-ds-windows.ps1 autostart on    # daemon at logon (hidden task, no time cap)
.\mdrv-ds-windows.ps1 restore    # remove shim (config kept)
```

### Start Menu shortcut

```powershell
.\mdrv-ds-windows.ps1 shortcut         # Start Menu entry "mdrv-ds-windows"
.\mdrv-ds-windows.ps1 shortcut-remove  # delete it
```

The entry runs this script's `open` verb (daemon up if down, then the tray
GUI), so the repo stays the single source of truth — no installer and no
second copy of the launch logic. It lives in the user's Start Menu
(`%APPDATA%\Microsoft\Windows\Start Menu\Programs`), needs no admin, and
breaks only if the repo moves (re-run `shortcut` after moving it).

Optional GUI at logon (off by default — the daemon task is independent):

```powershell
.\mdrv-ds-windows.ps1 gui-autostart on|off|status
```

`autostart on` self-deploys the daemon to
`%LOCALAPPDATA%\mdrv-ds-windows\` and registers a hidden logon scheduled
task (`mdrv-ds-windows daemon`, no execution-time cap, duplicates
ignored). The task runs `daemon --detach`: the CLI detaches from its
console and re-spawns itself windowless with output on
`daemon.log` — no terminal coupling, closing windows never kills it.
`autostart off` / `autostart status` manage it. The daemon is
single-instance via a named mutex (`Local\mdrv-ds-windows-daemon`,
flock equivalent): name-based, catches every launch path, and
kernel-released on exit or crash — a second instance (or a leftover
zombie) can never fight the live one for the pad.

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
  (`CreateFileW`/`ReadFile`/`WriteFile`/`GetOverlappedResult`/`CloseHandle`),
  **ntdll `NtReadFile`** (modern runtimes — Rust std included — read files
  via ntdll directly, bypassing kernel32), and hid.dll
  (`HidD_GetInputReport`). The selftest diag prints per-hook activity; if a
  future game patch resolves input APIs dynamically, the counters reveal
  it (fallback: inline hooks via retour).
- `NtReadFile` transforms only synchronously-completing reads (STATUS 0);
  genuinely async (overlapped/pending) reads are covered via the
  `ReadFile`/`GetOverlappedResult` path instead. `ReadFileEx` (alerted
  IO) is not covered.
- Shim config (`[ps]`/`[chords]`/`[input]`) is read once per game
  launch; daemon audio keys (`[usb]`/`[bt]`) hot-reload (~2 s).
- Calibration verbs require USB (BTHENUM rejects the 64 B feature
  framing, error 87). BT haptics require the quad recipe above; a stereo
  game session silently sends zero haptics (relaunch after endpoint
  changes — RE Engine opens its AudioClient once per run).

## Files

| File                                | Purpose                                             |
| ----------------------------------- | --------------------------------------------------- |
| `src/asi.rs`                        | DllMain, IAT hooks (read + write), transform tap    |
| `src/chords.rs`                     | PS-led chord engine (fire + mask semantics)         |
| `src/capture.rs`                    | Share-button shot: GDI+ PNG, shutter click          |
| `src/buttons.rs`                    | USB/BT button maps, touch decode, masking helpers   |
| `src/jack.rs`                       | Jack-detect latch, USB routing reports, sticky path |
| `src/bt.rs`                         | BT dialect: state/report builders, CRC, PadWriter   |
| `src/sink.rs`                       | 0x36 audio sink: sources, resample, haptics TLV     |
| `src/wasapi.rs`                     | WASAPI capture (CABLE endpoint, process loopback)   |
| `src/resample.rs`, `src/opusenc.rs` | 48k->45k resampler, Opus CBR wrapper                |
| `src/calibration.rs`                | NVS finetune + native 0x82 calibration protocol     |
| `src/deadzone.rs`                   | Radial inner/outer math + report shape dispatch     |
| `src/mouse.rs`                      | SendInput absolute cursor (virtual desktop)         |
| `src/pad.rs`                        | SetupDi/HidD pad enumeration (gamepad collection)   |
| `src/config.rs`                     | TOML schema, Linux-parity config resolution         |
| `src/ffi.rs`                        | Raw Windows FFI (kernel32/setupapi/hid/user32)      |
| `src/bin/mdrv-ds-windows.rs`        | CLI (status/install/daemon/devices/calibrate/bt/..) |
| `mdrv-ds-windows.ps1`               | PowerShell wrapper (build/daemon-start/..)          |

Daemon log: `%LOCALAPPDATA%\mdrv-ds-windows\daemon.log` (truncated per
start; jack latch edges, route engages, sink source lines, chord fires).
