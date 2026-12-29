# The FF16 shim — IAT hooking, report layouts, selftest

Date: 2026-09-05. Companion: [00-overview.md](00-overview.md).

## 1. Why an in-process shim at all

FF16 reads the DualSense directly through the raw Windows HID stack
(`ffxvi.exe` imports `hid.dll`, `xinput1_4`, `dinput8`; no
Windows.Gaming.Input, no GameInput, no libScePad on this build). There is
no user-mode way to rewrite HID input system-wide without a filter
driver, and virtualizing the pad breaks haptics/triggers (identity must
stay genuine). So transforms happen **inside the game process**, at the
API boundary where input reports are consumed. The game folder already
contains an Ultimate-ASI-Loader `dinput8.dll` (for FFXVIFix) — it loads
`*.asi` plugins from the game directory, which is our injection vector:
no DLL-name hijacking, no drivers, no admin.

## 2. Hook set and the two traps

Hooked via IAT patching of `ffxvi.exe`: `CreateFileW/CreateFileA`
(track handles whose path matches the DualSense — both USB
`vid_054c&pid_0ce6` and BTHENUM `vid&0002054c_pid&0ce6` forms),
`ReadFile`, `WriteFile` (output-side: sticky jack-path rewrite of the
game's `0x02` reports, honoring `[usb] route`; USB only — BT game writes
carry a CRC a byte patch would break; in-place, never a stack copy —
overlapped writes outlive the frame), `GetOverlappedResult(Ex)` (async
completions), `CloseHandle` (untrack), `HidD_GetInputReport`, and —
critically — **`ntdll!NtReadFile`**.

Trap A: the import directory is **DataDirectory[1]** at
`nt + 24 + 120` for PE32+ — not `+112` (that is DataDirectory[0],
exports; EXEs have none, so the walk silently no-ops'd).

Trap B: the walk must use **loaded-image math** (`base + rva`), not
file-offset conversion (`raw + delta`) — the original hybrid produced
garbage addresses and zero patches.

Trap C (the big one): modern runtimes read files via **`NtReadFile`
directly**, bypassing kernel32!ReadFile entirely — hooking only the IAT
slot for `ReadFile` catches nothing from Rust-std-style loaders.
`NtReadFile` is the choke point; on synchronous completion
(`NTSTATUS == 0`) the byte count is `IoStatusBlock + 8` (Information).

Per-report pipeline (in `transform()`): shape check → BT inter-frame
check (`[1] & 0x0F != 0x01` → **neutralize**, see below) → chord engine
step (mask combo buttons until PS release) → PS swallow → stick dead
zone. Everything else passes verbatim: feature reports, output writes
(adaptive triggers!), audio, identity.

## 3. Report layouts (authoritative)

Sources: Linux proxy `layout_for()` (input), mdrv-ds `audio.rs` volume
report (output state), dualshock-tools `DS5OutputStruct.pack()` (output
state cross-check). The last one matters: their bytes are id-less, so +1
for ReadFile buffers.

**USB input 0x01 (64 B):** sticks @1..5; L2/R2 analog @5/@6; hat+face @8
(hat = low nibble, 8 neutral; face = high nibble square 0x10 cross 0x20
circle 0x40 triangle 0x80); L1 0x01 R1 0x02 create 0x10 options 0x20
L3 0x40 R3 0x80 @9; PS 0x01 touchpad 0x02 mute 0x04 @10; touch @33;
IMU @16.

**BT input 0x31 (78 B):** `[1]` = seq<<4 | payload-type (**0x01 = real
input**; anything else = echo/uplink/sync frame — BTHENUM delivers those
to readers too, so the shim neutralizes them). sticks @2..6; L2/R2
analog @6/@7; hat+face @9; button set @10; PS/touchpad @11. **Bytes 12+
are a firmware timestamp — never inputs.**

**47-byte output state (USB 0x02 @1..48; BT 0x31 @3..50 with tag
0x10 at [2]):** valid0 @0 (0x01 rumble R, 0x02 rumble L, 0x04/0x08
trigger L/R, 0x10 hp-vol, 0x20 spk-vol, 0x40 mic-vol, 0x80 audio);
valid1 @1 (0x10 player LEDs, 0x40 LED color, 0x80 audio2); rumble R/L
@2/@3; hp/spk/mic vol @4/@5/@6; audio ctl @7; trigger L mode @21, R @22,
L params @23, R @33; audio2 preamp @37; player LEDs @43; LED RGB @44-46.

## 4. Inter-frame neutralization (ghost-input defense)

While a 0x36 audio stream runs with `r[4]=0xFF`, the pad emits ~94
echo/mic-uplink frames per second; BTHENUM surfaces them as input
reports and FF16 parsed them as phantom buttons (held d-pad up). The
primary fix is `0xFE` (see [10-bt-audio-bthenum.md](10-bt-audio-bthenum.md)
§4); the shim additionally neutralizes any frame failing the payload-type
check: sticks centered, buttons zeroed, hat set neutral, triggers zeroed.
A completed read cannot be dropped, but a defused frame is inert.

## 5. Selftest methodology

`selftest` stages a scratch dir with the game's own ASI loader, our shim
(as `mdrv-ds.asi`), and an identity config, then runs a copy of the CLI
exe which `LoadLibrary`s the loader — proving the full chain (loader →
shim → IAT patch → handle tracking → transform) against real pad traffic
without launching the game. PASS criteria: ≥100 reads, byte-exact
identity, hook-transform counter ≥100. Diag exports
(`mdrv_ds_diag`, `mdrv_ds_transform_count`) expose patch counts and
per-hook "fired" bits; the pad must be awake (keep-alive is spawned).

This caught the real-world failures that unit tests cannot: the import
directory offset, the RVA math, and the NtReadFile bypass.

## 6. Operational notes

- Config is resolved once per game launch: game-dir `mdrv-ds.toml`
  override → `%APPDATA%\mdrv-ds\config.toml` → defaults.
- Chord semantics are Linux-parity: fire once per PS press cycle; the
  combo button (and PS in swallow mode) is masked until PS release, so
  releases never surface as fresh presses. Analog L2/R2 chords fire
  past `[chords] trigger_threshold` (percent of full pull, default 25)
  with 0x30 release hysteresis.
- Streamed games get the same chords (`[chords] stream = true`, the
  default; restart applies). While a Moonlight/Sunshine stream is up
  the host's ViGEmBus driver creates a virtual gamepad — an Xbox 360
  pad (`vid_045e&pid_028e&ig_*`) or, when the client reports a
  PlayStation controller (the PS4 Moonlight client does), the
  DualShock 4 Sunshine emulates (`vid_054c&pid_05c4`, a single
  non-composite devnode, so physical DS4 pads never match); the
  daemon's 2 s discovery loop opens its gamepad interface, and a
  chords-only reader translates each report (XUSB frame or DS4
  report) into a DualSense USB frame for the unchanged chord engine —
  guide is PS, A/B/X/Y are Cross/Circle/Square/Triangle, Back/Start
  are Create/Options, LB/RB are L1/R1, and on the DS4 shape
  Share/Options/PS/touchpad-click keep their own bits. Triggers and
  sticks stay unmapped
  (streamed games hold them constantly; a mapped RT would fire a bound
  R2 chord the moment Guide is pressed). Nothing is ever written to the
  virtual pad and it stays out of the Pads panel; the swallow masks are
  void there too, since the game reads ViGEm directly — a chord button
  pressed during a streamed chord also reaches the game. The frame is
  located by its header (XUSB `00 14`, DS4 report id `01`; bare or
  behind hidclass's report-id byte); a virtual pad that does not match
  is logged once with a `MDRV_PAD_DEBUG=1` hint instead of failing
  silently.
- Chord actions: `shell:<command>` spawns powershell;
  `mdrv:mouse-toggle` flips touchpad-as-mouse; `mdrv:shot` = the
  daemon's own capture; the `mdrv:*` combo names
  (snip, shot-full, clip-save, rec, gamebar, vol-up, vol-down, mute,
  play, next, prev, desktop, task-view, vd-left/right) and any
  `keys:<mods>+<key>` combo are sent as real keyboard input (user32
  `keybd_event`, mods held, key tapped, mods released, ~30 ms gaps, on
  a side thread so the HID read loop never stalls). Volume steps talk
  straight to the default render endpoint's IAudioEndpointVolume (COM,
  scalar ±1/28) and repeat while held - defaults 400 ms delay then 140
  ms, per binding via `@delay/repeat` (e.g. `mdrv:vol-down@300/120`).
  Every volume change is pushed to the GUI (pipe Status `volume_seq`/
  `volume`/`muted`) which shows a native Win32 volume card (CC0 System
  UIcons SVG via resvg, positioned per `[capture] toast_pos`).
  `mdrv:dantetl-overlay` / `mdrv:dantetl-capture` send "overlay"/
  "capture" over the local pipe `\\.\pipe\dantetl-commands`; the
  patched DanteTL artifact (a `CommandServer` in `ui/commands_windows.py`
  wired in `bootstrap.py` onto `MainWindow._hotkey_activated`) applies
  them on its Qt thread - direct app control, no synthetic keys.
  Live config edits apply via pipe reload - no daemon restart needed.
- `mdrv:shot` is the daemon's own PS5-style capture instead of a key
  combo: BitBlt of the whole virtual desktop (top-down 32bpp
  CreateDIBSection, SRCCOPY|CAPTUREBLT), PNG encode via GDI+
  (GdipCreateBitmapFromHBITMAP → GdipSaveImageToFile), a synthesized
  camera-shutter wav on the default output device (winmm `PlaySoundW`,
  async; `[capture] sound`/`sound_file` to tune), then a GUI toast
  (overlay `WindowKind::Overlay` window, top-center card, fades ~0.5 s).
  Default folder %USERPROFILE%\Pictures\Screenshots, name
  `YYYY-MM-DD_HH-MM-SS.png` ([capture] dir overrides). Failures surface
  in the toast, the daemon log and `status` (`shot_path`/`shot_err`).
- `mdrv:legend` (aliases `mdrv:chord-legend`/`mdrv:chords`/`mdrv:help`)
  shows the chord legend: a topmost GUI popup listing every `[chords]`
  binding (button + human label, combos like `Win+Shift+S`); it closes on
  the first new button press (one that was up when it appeared) or after
  `[chords] legend_ms` (default 10000 ms, clamped 2000-60000). The pipe
  `action` verb (`{"v":2,"cmd":"action","spec":"mdrv:legend"}`) fires any
  `[chords]` binding through the daemon (`{"event":"action","ok":true,
  "spec":...}` back), so the GUI can open the legend itself.
- `mdrv:keyboard` (aliases `mdrv:osk`/`osk:toggle`) toggles the
  on-screen keyboard window: the daemon pushes `{"event":"keyboard"}`,
  and with no GUI connected it starts one with `--keyboard` (showing
  only the keyboard). While the window is open the GUI sends `osk-on` /
  `osk-off`; the daemon then keeps forwarding dashboard nav keys even
  though the dashboard lacks the focus (the user is in a game), and the
  right stick moves the keyboard window instead of the mouse cursor.
- The daemon does NOT transform game input — masking happens only in the
  shim (in-process). The daemon acts on the same chords via its own
  shared read (HID multicasts to all handles).
