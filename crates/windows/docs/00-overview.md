# mdrv-ds — overview

Companion doc set for the README (quick start lives there). Style follows
the Linux mdrv-ds docs at `E:\@\x\m\v270\mdrv-ds\`. Date: 2026-11-24.

| File                                             | Topic                                                           |
| ------------------------------------------------ | --------------------------------------------------------------- |
| [10-bt-audio-bthenum.md](10-bt-audio-bthenum.md) | Native-Bluetooth audio: protocol, rate model, the 0xFE fix      |
| [15-usb-jack-routing.md](15-usb-jack-routing.md) | USB 3.5 mm jack routing: detect, engage/re-assert, sticky path  |
| [20-dead-ends.md](20-dead-ends.md)               | Everything tried that failed, and why (do not re-try blind)     |
| [70-gui.md](70-gui.md)                           | Tray GUI: pipe protocol, live vs restart-only knobs, icon build |
| [30-shim-and-input.md](30-shim-and-input.md)     | FF16 in-process shim: IAT hooking, report layouts, selftest     |
| [40-calibration.md](40-calibration.md)           | Firmware stick calibration: NVS block, recipes, hardware record |
| [60-gaming-tune.md](60-gaming-tune.md)           | Host-side background-process tune (update/search/VBS off) - DO NOT revert "helpfully" |

## TL;DR — what exists and works

Windows sibling of mdrv-ds (Linux), scoped to one machine + one game:
FF16 over USB **and** Bluetooth, pad identity never virtualized (no
ViGEm/HidHide), haptics/audio paths preserved by construction.

Deployed and verified end-to-end:

1. **In-game shim** (`mdrv-ds.asi`, loaded by the game's existing
   Ultimate-ASI-Loader `dinput8.dll`): IAT hooks on
   `CreateFileW/ReadFile/NtReadFile/GetOverlappedResult/HidD_GetInputReport`
   in `ffxvi.exe`; stick dead zone (`[input]`), PS-led chord masking
   (`[chords]`, Linux-parity semantics), PS swallow, and BT inter-frame
   neutralization. Selftest-verifiable without launching the game.
2. **Daemon** (`mdrv-ds daemon`): chords (touchpad-as-mouse with
   laptop-style relative movement, tap-to-click, drag and long-press /
   PS+press right click via SendInput), transport-aware keep-alive,
   optional continuous BT audio sink, USB jack routing.
3. **Native-BT audio** (`bt audio` / `[bt] audio = true`): WASAPI capture
   from VB-CABLE's **CABLE Output** endpoint → resample 45 kHz → Opus CBR
   160k → paced 0x36 reports → pad speaker/jack over BTHENUM. FF16 music,
   wirelessly, zero dongle, zero emulation.
4. **Firmware calibration CLI** (`calibrate`): NVS finetune block
   dump/apply/restore (feature reports 0x80/0x81), native 0x82
   recalibration, reboot.
5. **Diagnostics**: `buttons` (live input dump, `--raw`), `bt tone`
   (Phase-1 tone), `bt audio probe` (capture-side), `bt bench` (write
   latency), `selftest` (hook chain proof).

## Hard rules (breaking any of these breaks things)

1. **0x36 control TLV must be 0xFE, not 0xFF.** 0xFF ("mic included",
   vdsd parity) makes the pad emit one echo frame per report (~94/s);
   BTHENUM delivers them to readers and FF16 parses them as phantom
   buttons. 0xFE suppresses them completely with zero audio penalty.
2. **Every BT output report carries a valid CRC-32** (reflected
   0xEDB88320, seed byte 0xA2, final complement, LE) over
   `report[..len-4]`. CRC-less reports disrupt the pad's input stream.
3. **0x36 streams must end with a recovery burst** (10 idle CRC'd 0x31s).
   An abruptly-stopped stream can wedge pad input until power-cycle
   (hold PS ~10 s). Never Ctrl+C a sink; let `--seconds` elapse.
4. **BT input layout is authoritative**: `stick0=2, btn0=9, trig0=6`
   (L2@6, R2@7). Bytes 12+ are a firmware timestamp — parsing them as
   triggers produces phantom trigger sweeps (this cost a full day).
5. **Windows HID paths come in two forms**: USB `vid_054c&pid_0ce6`,
   BTHENUM `vid&0002054c_pid&0ce6` (service-GUID prefixed). Match both
   or BT features silently find "no pad".
6. **Never fire BT output traffic at a pad someone is playing on** without
   asking. Audio sessions belong to the daemon (single writer, own seq
   family).
7. **Daemon-side USB reports must never claim rumble/trigger authority**
   (valid bits 0x01–0x08): RE Engine issues trigger effects once per
   session, and we are a second writer beside the game. Volume/audio-
   control bits only (see [15-usb-jack-routing.md](15-usb-jack-routing.md)).
8. **BTHENUM frames carry no `A1` HIDP prefix** — every Linux-frame byte
   index shifts down by one when porting (jack detect at 55 not 56; the
   stick map's `stick0=2` is the same shift). See
   [20-dead-ends.md](20-dead-ends.md) #16.
9. **RE Engine opens its AudioClient once per game run** — endpoint or
   channel-count changes need a game relaunch; audio sources must detect
   process death and re-target a fresh pid (Empty vs Disconnected on the
   capture channel).

## Config

`%APPDATA%\mdrv-ds\config.toml` (Windows Roaming profile).
Sections: `[ps]`, `[chords]` (button → `shell:` / `mdrv:mouse-toggle`, plus
`stream` for streamed-game chords and `legend_ms` for the chord-legend
popup),
`[input]` (inner_dz/outer_dz/curve), `[calibration]` (12×u16 NVS block),
`[daemon]`, `[bt]` (audio/jack/volume/bitrate/no_mic). Shim resolution:
game-dir `mdrv-ds.toml` override → home config → defaults. Read once per
game launch / daemon start.
