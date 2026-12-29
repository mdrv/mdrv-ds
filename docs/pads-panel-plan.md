# Pads panel plan — per-pad Disconnect, color, and a complete Pads screen

Status: implemented (§5 Must 1–5 and Nice 6–9 shipped, 8 partial; §9 hardware pass
and Nice 10 remain). Scope: `mdrv-ds` daemon + nsh GUI dashboard.
Audience: implementer. Protocol claims marked **[HW]** need one DualSense + one DS4 on
real hardware to confirm before shipping the verb; everything else is verified against
the sources listed at the end.

---

## 0. Decisions at a glance

| Question | Decision |
|---|---|
| DualSense BT power-off | HID **feature report 0x08 "Bluetooth Control"**, 47 B, `[0]=0x08 [1]=0x02`, CRC-32 seed **0x53** over `[0..42]`, LE at `[43..46]` **[HW]** |
| DS4 BT power-off | Drop the ACL link: `IOCTL_BTH_DISCONNECT_DEVICE` (`0x41000c`) on a BT radio handle with the pad's reversed-byte address (the DS4Windows method). No unpair. |
| USB power-off | Impossible — no documented report on either pad. "Disconnect" on USB = daemon soft-disconnect (stop servicing + ignore until re-enabled). |
| Per-pad lightbar | Single serialized `PadCtl` per pad (wraps `PadWriter` in a mutex); the existing valid-flag isolation already prevents the routing loop from clobbering lightbar writes. Fix the `VF1_LED_COLOR = 0x40` bug (real flag is **0x04**). |
| Default colors | Sony player palette (kernel-exact): P1 blue, P2 red, P3 green, P4 pink; vivid = kernel dim bytes ×4. |
| Config shape | `[pads.pad."<identity>"]` sub-tables with `name` and `color`; `color = "auto"` default; applied live by the reader's existing 500 ms tick. |
| Wire | New commands `pad-disconnect`, `pad-identify`, `pad-rumble`, `pad-enable`; `PadSnapshot` gains `name`, `color`, `ignored`, `identifying`. **No PROTO bump** (additive `#[serde(default)]`). |
| Disconnect execution | Always performed **by the pad's own reader thread** via a `PadCtl` request, so the cleanup never races the reader. |
| Ignore list | Runtime-only (in-memory, not TOML). Lost on daemon restart — acceptable and documented. |

Rejected alternatives (kept short): `BluetoothRemoveDevice` (unpairs — destructive),
`BluetoothGATTDisconnect` (BLE API, pads are Classic BT HID — inapplicable),
`SetupDiSetClassInstallParams`/`CM_Disable_DevNode` (admin + kills the dev node for
everything), DS4 SET-feature `0xA0 Test` / `0xA1 Enable-BT` magic from Sony's leaked
`jedi_tool.py` (undocumented, bricking risk on clones), DualSense feature `0x80` test
channel "power charge off" (undocumented multi-param channel), persisting the ignore
list in TOML (transient semantics get sticky).

---

## 1. Protocol facts (verified)

### 1.1 Repo conventions (from `bt.rs`, `jack.rs`, `pad.rs`)

- **USB** WriteFile buffers include the report id at index 0 (`[0]=0x01/0x02/0x05`).
- **BT** buffers start with the report id too; the `0xA1`/`0xA2` HIDP transport byte is
  stripped by BTHENUM. All BT output reports end with a 4-byte little-endian CRC-32.
- CRC-32 = zlib CRC-32 (`poly 0xEDB88320`, init `0xFFFFFFFF`, final XOR) of
  `seed || report[..n-4]`; repo helper `bt::crc32_seed(seed, data)`. Seeds:
  input `0xA1`, output `0xA2`, feature `0xA3` (kernel `PS_*_CRC32_SEED`).
- `PadWriter::open(path, out_len)` writes the **exact** report length only; padded BT
  writes desync the pad. `out_len.max(48)` today (see risk R6).

### 1.2 DualSense output report — 47-byte common block

USB: 48-B buffer `[0]=0x02, common at [1..48]` (kernel declares 63 B = 1+47+15; the
repo writes 48 B and the pads accept it — keep 48). BT: 78 B
`[0]=0x31, [1]=seq<<4, [2]=0x10 tag, common at [3..50], [51..73]=0, [74..77]=CRC32-LE
seed 0xA2 over [0..73]`. Verified: kernel `dualsense_output_report_common`,
`dualsensectl`, PyDualsense, ds5-native, librecorsa, ds4u, iw4x (identical layouts).
Note two 0x31 framings exist in the wild ("tag" framing `31 <seq<<4> 10` — ours — and
"flag" framing `31 02`); both CRC the same way (HIDMaestro #80).

Common-relative offsets (add 1 for USB, 3 for BT):

| Off | Field | Notes |
|---|---|---|
| 0 | `valid_flag0` | 0x01 compat. vibration, 0x02 haptics select, 0x04 R trigger, 0x08 L trigger, 0x10 HP vol, 0x20 speaker vol, 0x40 mic vol, 0x80 audio control |
| 1 | `valid_flag1` | 0x01 mic-mute LED, **0x02 power-save control**, **0x04 lightbar control**, 0x08 release LEDs, 0x10 player LEDs, 0x20 haptic LPF, 0x40 vibration attenuation, 0x80 audio control2 |
| 2 | motor right (small/HF) | with flag0 0x03 |
| 3 | motor left (large/LF) | |
| 4 | headphone volume | 0–0x7F |
| 5 | speaker volume | 0–0xFF (PS5 uses 0x3D–0x64) |
| 6 | mic volume | 0–0x40 |
| 7 | `audio_flags` | bits 0–1 mic select, 2 echo-cancel, 3 noise-cancel, **5:4 output path** (0 HP, 1 L→both, 2 HP+speaker, 3 speaker) |
| 8 | `mute_button_led` | 0 off, 1 on, 2 pulse |
| 9 | `power_save_control` | bits: 0 touch, 1 motion, 2 haptics, 3 audio, 4 mic mute, 5 speaker mute, 6 headphones mute, 7 haptics mute |
| 10–20 | right trigger (mode + 10 params) | modes: 0x05 off, 0x21 feedback, 0x22 bow, 0x23 galloping, 0x25 weapon, 0x26 vibration, 0x27 machine |
| 21–31 | left trigger (mode + 10 params) | |
| 32–35 | host timestamp (u32 LE) | kernel fills; leave 0 |
| 36 | `reduce_motor_power` | low nibble grips, high nibble triggers, 12.5 % steps (valid: flag1 0x40) |
| 37 | `audio_flags2` | bits 0–2 speaker pre-gain (valid: flag1 0x80) |
| 38 | `valid_flag2` | 0x01 LED brightness, 0x02 lightbar setup, 0x04 compat. vibration2 |
| 39 | `haptics_flags` | bit 0 LPF |
| 40 | reserved | |
| 41 | `lightbar_setup` | 0x01 light on, 0x02 light out (valid: flag2 0x02) |
| 42 | `led_brightness` | dims **player + mic** LEDs: 0 high, 1 mid, 2 low (valid: flag2 0x01) |
| 43 | `player_leds` | bits 0–4 = LED 1–5; bit 5 = instant |
| 44/45/46 | lightbar R/G/B | valid: **flag1 0x04** |

**Repo bug (fix in `bt.rs` line 127):** `pub const VF1_LED_COLOR: u8 = 0x40;` — 0x40 is
`VIBRATION_ATTENUATION_ENABLE`; the lightbar valid bit is **0x04**. Kernel, dualsensectl,
librecorsa, ds4u and iw4x all use 0x04; `StateBlock::lightbar()` therefore never claims
lightbar authority and today's `nsh-cli`-style `lightbar r g b` verb almost certainly
does nothing on real pads. Also note the kernel worker only ever sets flag1 bits
0x04/0x10/0x80 — never 0x40.

Player-LED patterns (centered, PS5 style), verified in kernel + dualsensectl
(dualsensectl adds two extra patterns):

| Slot | Bits |
|---|---|
| none | 0x00 |
| 1 | 0x04 |
| 2 | 0x0A |
| 3 | 0x15 |
| 4 | 0x1B |
| 5 | 0x1F |
| 6 (dualsensectl) | 0x11 |
| 7 (dualsensectl) | 0x0E |

### 1.3 DualSense power-off (BT): feature report 0x08

`dualsensectl command_power_off` ("power-off — Turn off the controller (BT only)"):

```
buffer 47 bytes, [0] = 0x08 (feature report id)
       [1] = 0x02 (DS_BLUETOOTH_CONTROL_OFF; 0x01 = ON)
       [2..47] = 0
over BT: crc32 = crc32_le(0xFFFFFFFF, seed 0x53, 1); crc = ~crc32_le(crc, buf[0..43])
       buf[43..47] = crc32 LE        (dualsensectl PS_FEATURE_CRC32_SEED = 0x53)
sent with HidD_SetFeature / hid_send_feature_report
```

Verified by dualsensectl (field-proven tool) and libdualsense (same lineage); Fandom
DualSense data structures corroborate "Set Bluetooth control 0x08: State 1=ON, 2=OFF",
and both USB and BT report tables list feature 0x08 (47 B).

**Seed caveat:** the kernel validates *incoming* feature reports with seed 0xA3
(`PS_FEATURE_CRC32_SEED 0xA3`); dualsensectl sends 0x08 with **0x53** and it works, so
the pad most likely does not validate host→pad feature CRCs (or accepts either).
**[HW] Ladder to run once:** ① 47 B, seed 0x53; ② 48 B (Windows may report
`FeatureReportByteLength` 48 — descriptor says 47 payload + id), CRC over `[0..43]` at
`[44..47]`, seed 0x53; ③ same two with seed 0xA3. Also **[HW]** confirm the pad
actually powers down under BTHENUM/Windows (Linux-verified only). Windows `HidD_SetFeature`
already exists in `ffi.rs` (line 139) — no new FFI needed for this verb.

**USB:** feature 0x08 exists on USB too, and `dualsense-ps5-mitm` captured a real pad
receiving `08 02` over USB and *dropping its BT link* — that is transport control, not a
power-off; a USB-powered pad will not power down (it may just drop any BT link). Do not
send 0x08 on USB. USB power-off is impossible; "Disconnect" on USB = soft-disconnect.

### 1.4 DualShock 4 output reports

Common block is 10 bytes; verified in kernel `dualshock4_output_report_common`, DS4Windows
(Jays2Kings `DS4Device.cs` output thread), DS4-BT wiki table, Chromium, ds4drv, iw4x:

| Common off | Field |
|---|---|
| 0 | `valid_flag0`: 0x01 motor, 0x02 LED color, 0x04 LED blink; 0x10/0x20/0x40/0x80 = L/R/mic/speaker volume enables (high nibble) |
| 1 | `valid_flag1` (unused by us) |
| 2 | reserved |
| 3 | motor right (weak) |
| 4 | motor left (strong) |
| 5/6/7 | lightbar R/G/B |
| 8 | blink on, centiseconds (10 ms units), max 255; kernel default 50/50 when 0 |
| 9 | blink off, centiseconds |

- **USB 0x05 (32 B):** `[0]=0x05`, common at `[1..11]`, volumes at `[21..24]`
  (L/R/mic/speaker), `[25]` audio enable (Chromium writes 0x85). No CRC. DS4Windows
  writes `[1]=0xFF` (claims everything, volumes→0); we will write `[1]=0x02` (color only)
  or `0x01|0x02` for rumble tests so volumes/mic are never touched.
- **BT 0x11 (78 B):** `[0]=0x11`, `[1]=hw_control` (0x80 HID, 0x40 CRC32-enable, low 6
  bits poll interval in ms; kernel default 4 ms → 0xC4; repo writes 0xC0 — interval 0 is
  clamped to 1 ms per Fandom), `[2]=audio_control` (0 = audio/mic off — DS4Windows pads
  are known to have no BT audio because they leave this 0), common at `[3..13]`, volumes
  `[21..24]`, `[74..77]` CRC32-LE seed 0xA2 over `[0..73]`. Kernel always writes
  `hw_control = 0xC0 | interval` and the CRC; keep the repo's 0xC0 + `put_crc`.
- Kernel compat rule: when updating rumble or lightbar it ORs `valid_flag0 |= 0x03`
  (motor|LED) for third-party pads — copy this.
- Rumble auto-stops in firmware after ~5 s (DS4Windows comment); still send a zeroed
  burst after the test.
- DS4 USB output report length is 32 B; today's `PadWriter::open` forces `out_len ≥ 48`
  (risk R6). DS4 USB verbs must use the caps-reported length.
- No lightbar re-assert needed on either transport: color persists until the next writer
  changes it (DS4Windows sends on change only; the routing loop's DualSense re-asserts
  claim no lightbar authority — see 1.6).

### 1.5 DS4 power-off (BT): drop the ACL link

There is **no documented HID output/feature report** that powers a DS4 off (surveyed:
kernel hid-playstation/hid-sony, DS4Windows, DS4-BT wiki, ds4drv, iw4x, RE blog
feature list). DS4Windows `DisconnectBT()` is the shipped method, verified in
Jays2Kings/DS4Windows `DS4Device.cs` (branch `jay`):

1. `BluetoothFindFirstRadio` → radio handle.
2. `DeviceIoControl(radio, IOCTL_BTH_DISCONNECT_DEVICE = 0x41000c, &addr, 8, …)` where
   `addr` = the pad's BT address as a **reversed-byte** (little-endian) L2CAP/BCD value.
3. The ACL link drops; the pad powers itself off. Pairing survives.

Ryochan7/DS4Windows issue #2870 confirms userspace expectation: "Disconnect BT" powers
the controller off; PS+Start does the same on console. Needs new FFI
(`BluetoothFindFirstRadio`, `DeviceIoControl`, `BLUETOOTH_FIND_RADIO_PARAMS`);
runs fine unelevated (DS4Windows does). **[HW]** verify on the user's stack.

### 1.6 Writer-conflict rules (DualSense USB heartbeat vs lightbar)

The routing loop's `usb_reassert_report` writes `state[0]=0x80` only (audio_control
valid), and `usb_engage_report` writes flag1 = 0x00 — both verified in `jack.rs`
(lines 129/137/196/227). Output-report valid flags mean each report applies only what it
claims, and the pad retains everything else, so:

- **Merge rule:** a lightbar write (`flag1 = 0x04` + RGB) never collides with the
  routing heartbeat (`flag1 = 0` or flag0-audio-only). No merge logic needed.
- **One handle, one writer:** `PadWriter` cycles `seq` and is not `Sync`. All verb
  writes (lightbar, identify pulse, rumble, power-off) go through a per-pad
  `PadCtl { writer: Mutex<PadWriter> }` shared by the reader thread, the routing loop
  (unchanged) and the pipe verb executor (`pipe::PAD_CTLS` registry, mirroring `PADS`).
- External owners: Steam Input, DS4Windows/DSX, HidHide can fight us for the lightbar.
  Mitigations: detect DS4Windows/HidHide at enumeration (driver key / `hid_hide` service
  presence) and badge the pad "external owner" in the UI (nice-tier), and honor
  `[pads] style = "off"` globally (see §3). Nothing else is reliably detectable.

### 1.7 Sony player colors (for `color = "auto"`)

Kernel `dualshock4_set_default_lightbar_colors`: "Use same player colors as
PlayStation 4": P1 `(0x00,0x00,0x40)` blue, P2 `(0x40,0x00,0x00)` red,
P3 `(0x00,0x40,0x00)` green, P4 `(0x20,0x00,0x20)` pink (kernel writes these dim values).
Presets in mdrv-ds: **vivid = ×4**: `#0000FF`, `#FF0000`, `#00FF00`, `#800080`; dim
palette offered as "Sony (dim)". Slot ≥5: no color, DualSense player-LED pattern 5.
DualSense auto additionally sets player-LED pattern 1..5 by slot. The DualSense player
LEDs are on/off white only (kernel `led_classdev` max_brightness 1) — no per-LED color
over HID; lightbar carries the color.

---

## 2. Config design (`config.toml`)

```toml
[pads]
p1 = "a453854cdafd"          # existing
style = "auto"               # global master switch: "auto" | "off" (off = we never write LEDs)

[pads.pad."a453854cdafd"]
name = "Couch"
color = "auto"               # "auto" | "#rrggbb" | "none"

[pads.pad."8&3b24c1c1&0&0000"]
name = "Grey DS4"
color = "#808080"
```

- Daemon: `PadsCfg { p1: String, #[serde(default)] pad: HashMap<String, PadPadCfg>,
  #[serde(default)] style: Style }`, `PadPadCfg { name: String (default ""),
  color: String (default "auto") }`. Quoted keys are required (identities may contain
  `-_ .:&`; dots would otherwise nest).
- Validation (`validate_pads_cfg`, used by daemon load + GUI before write): identity
  charset `^[A-Za-z0-9_\-\. :&]+$` (protects the TOML header), name ≤ 24 chars, no
  control chars or `"`/`\`, color must parse as `auto|none|#rrggbb`. Invalid entries:
  daemon logs + drops the key, sets `config_error`; GUI blocks the write and toasts.
- **Hot-reload:** `do_reload` diffs `[pads.pad]` maps; changed pads → status "applied".
  Readers do not need a push: the per-pad style (resolved color + DS4 color bytes +
  DualSense player LEDs/brightness) is recomputed in the reader's existing 500 ms tick
  (same pattern as the touch-settings reload) and written only when the style hash
  changes. `pads.p1` stays applied-live as today.
- **Auto slot colors:** resolved per pad as: P1 → blue, then remaining live pads in
  player order → red, green, pink, none. Re-computed on the same tick, so reshuffling
  P1 re-colors pads within ≤500 ms. DS4 gets color only; DualSense gets color +
  player-LED pattern.
- **Port identities:** pads without HID serial get path-instance identities
  (`8&…&0000`) that change when replugged into another port. Behavior: config row goes
  stale silently; the card shows a "port id" badge and the user re-picks color/rename
  once. (Later: identity alias `[pads.alias."<hash8>"] = "identity"`.)
- Ignored pads are **not** config (transient; §4). `[pads] style` persists; ignore does not.

---

## 3. Wire additions (`pipe.rs`, PROTO = 2, JSON lines)

New client → daemon commands (all take the pad identity; unknown/absent identity →
`{"event":"error","cmd":…,"what":"pad-not-live"}`):

| Command | Payload | Daemon action | Reply |
|---|---|---|---|
| `pad-disconnect` | `{"v":2,"cmd":"pad-disconnect","pad":"<id>"}` | enqueue DisconnectReq into that pad's `PadCtl`; the pad's own thread does §5 and cleanup; reply is `ok:true` ("requested") | `{"event":"pad-disconnect","ok":true,"pad":"…"}` |
| `pad-identify` | `{"v":2,"cmd":"pad-identify","pad":"…"}` | ~3 s blink/pulse via PadCtl worker; auto-cancels; re-issue to re-trigger | `{"event":"pad-identify","ok":true,"pad":"…"}` |
| `pad-rumble` | `{"v":2,"cmd":"pad-rumble","pad":"…","weak":160,"strong":160}` | 300 ms burst then zero, via PadCtl | `{"event":"pad-rumble","ok":true,"pad":"…"}` |
| `pad-enable` | `{"v":2,"cmd":"pad-enable","pad":"…"}` | remove identity from the runtime ignore set; enumeration re-attaches ≤2 s | `{"event":"pad-enable","ok":true,"pad":"…"}` |

`Status.pads` entries (`PadSnapshot`) gain additive `#[serde(default)]` fields:
`name: String` ("" default), `color: String` (`"#rrggbb"` resolved, "" = auto/none),
`ignored: bool`, `identifying: bool` (transient, from `PadCtl` state). **No PROTO bump:**
additive defaults deserialize cleanly on both sides (precedent: `pads` itself, and the
GUI test `pads_survive_the_wire` for v1 daemons). Old GUIs ignore the new fields; new
GUI against an old daemon shows fallbacks and toasts the `error` event when it calls a
command the daemon doesn't know.

---

## 4. Disconnect semantics (state machine)

- **DualSense BT:** reader thread receives DisconnectReq → `bt::power_off_bt()` (§1.3,
  feature 0x08 via `HidD_SetFeature`, exact `feature_report_len`, CRC ladder ①) → keep
  reading; the pad vanishes within ~2 s (read error → existing `drop_pad` cleanup). If
  still alive after 3 s (**[HW]** clones may ignore it): report `ok:false` in the next
  status (`disconnect_failed` flag) and keep servicing; UI offers "Drop link (BT)" which
  uses the §1.5 IOCTL fallback as a second attempt. Never silently half-drop.
- **DS4 BT:** same request shape → `ffi::bt_disconnect_device(addr)` (§1.5). Address:
  read once at enumeration from feature 0x09 pairing info (DualSense: 20 B `[0]=0x09
  [1..7]=pad MAC [8..19]=…`; DS4 GET 0x12 15 B — **[HW]** confirm DS4 shape under
  BTHENUM; fallback: parse the pad MAC from the BTHENUM device path container id if
  present, else fail with a clear error). Pad vanishes → normal cleanup.
- **USB (either pad):** add identity to the runtime ignore set, then `drop_pad` (routing
  stop + `pipe::pad_disconnected` + remove from `serviced`). The 2 s enumeration loop
  skips ignored identities, so nothing re-attaches. DualSense USB keepalive stops with
  the reader (the pad stays powered — that's fine and expected on USB).
- **Ignore set:** `pipe::IGNORED: Mutex<Vec<String>>` beside `PADS`; exposed via
  `PadSnapshot.ignored` only while the pad is *not* live; live-but-ignored pads don't
  exist (they're dropped). GUI gets a persistent "Ignored pads" card listing identities
  + Re-enable chips (`pad-enable`), sourced from the ignore set (a new `ignored: [..]`
  field inside `Status`? No — keep it on the snapshot only for live pads **and** add
  `Status.ignored_pads: Vec<String>` `#[serde(default)]` so dropped pads stay visible).
- **P1/cursor/audio ownership:** unchanged behavior covers it — dropping P1 makes
  `cursor_owner()`/`is_audio_pad()` fall back (500 ms re-eval); disconnecting the audio
  pad stops its routing loop via the existing `drop_pad` path.

---

## 5. Feature list (Pads panel)

**Must (shipped):**
1. **Disconnect** per pad with two-step confirm (§4), incl. USB soft-disconnect + Re-enable.
2. **Color** per pad: auto (Sony palette by slot) / none / custom `#rrggbb`; DualSense
   auto also drives player-LED patterns; applied live on the 500 ms tick.
3. **Identify** (blink/pulse ~3 s): DS4 hardware blink (`0x04`, 20/20 cs), DualSense
   host-driven pulse (no blink fields in the report — verified) via PadCtl worker.
4. **Make P1** (exists) kept, moved into the selected-pad action row.
5. **Battery** bar + charging badge per card (data already on the wire; render it).

**Nice:**
6. **Rename** (`[pads.pad."id"] name`, shows in card + status pusher). *(shipped)*
7. **Rumble test** (DualSense flag0 0x03 + motors; DS4 flag0 0x01 + motors; 300 ms). *(shipped)*
8. Ignored-pads management card polish (rename ignored identities, "port id" badges).
   *(partial: the "Ignored pads" list section with Re-enable shipped)*
9. DualSense LED brightness presets (0/1/2) + player-LED pattern override (0–7).
   *(shipped)*
10. External-owner badge (DS4Windows/HidHide detection) + global `style = "off"` UI.

**Later:** fw version via feature 0x20; per-pad volume/mic-mute widgets; trigger test;
DS4 v1 (`05c4`) / adapter (`0ba0`) / DualSense Edge (`0df2`) PIDs in `model_from_path`;
identity aliasing for port-id pads; per-pad audio-route chips.

---

## 6. UI sketch (dashboard never scrolls)

```
┌ Pads ────────────────────────────────────────────────────────┐
│ [● P1 Couch   87%▮]  [● Pad b4d2…  40%▮⚡]  [○ Grey DS4 …]   │  ← pad cards row (≤4/row, wrap)
│   (selected: thicker border + color dot; tap to select)      │     battery = 10-seg bar or %; ⚡charging badge
├ Selected: Couch ── DualSense · Bluetooth ────────────────────┤
│ identity a453854cdafd   battery 87% charging                 │
│ [Make P1] [Identify] [Rumble] [Rename…]                      │  ← action chips 2×2
│ [Disconnect…]  color: ● ● ● ● ●  [custom…]                   │  ← disconnect chip red-ish; swatch row
├ Ignored ─────────────────────────────────────────────────────┤
│ 8&3b24c1c1… [Re-enable]                                      │  ← only when non-empty
├ Footer: A select · B back · X confirm · Y Identify ──────────┤
└──────────────────────────────────────────────────────────────┘
```

- Disconnect confirm: first tap swaps the chip to "Really disconnect? [X] yes · [B] no"
  (in-place, no modal — the dashboard has no modal layer today); auto-reverts after 5 s.
- Color picker: 5 preset swatches (4 Sony vivid + white) + "custom" entry that steps
  R/G/B with left/right and applies live (config write debounced 1 s via
  `edit_and_reload`). Swatch = small styled box filled with the color (nsh styled
  element; keep it inside the GUI's existing theme/token styling).
- Rename: inline single-line entry, Enter commits through the same helper.
- All gamepad-navigable (existing nav layer); every action is also mouse-clickable.

---

## 7. Implementation plan, by file, in order

**Step 1 — `crates/windows/src/bt.rs` (protocol core, CLI-testable)**
- Fix `VF1_LED_COLOR` → `0x04`; add `VF1_VIBRATION_ATTENUATION: u8 = 0x40` (keep the
  old name as deprecated alias constant to avoid silent semantic drift). Test: built
  block flag bytes == expected constants.
- `StateBlock` additions: `player_led_pattern(slot: usize)`, `led_brightness(v: u8)`,
  `rumble(l: u8, r: u8)` (flag0 0x03), `color_only(r,g,b)` (flag1 0x04 only).
- DS4 builders: `Ds4Out` (works for both framings): `ds4_usb_report(color/rumble/blink)`
  → 32 B from caps-provided len, `ds4_bt_report(..)` → 78 B `0xC0` + `put_crc`;
  `ds4_identify_report()` (blink 20/20, flag0 `0x04|0x03`). Tests: byte offsets vs
  DS4Windows/Chromium fixtures (rumble [3]/[4], RGB [5..7], blink [8]/[9] common-relative).
- `power_off_dualsense(report_len) -> Vec<u8>`: feature 0x08 bytes + CRC ladder param;
  test with a hard-coded expected buffer (compute fixture once with zlib crc32).
- `identify_pulse_frames(color, n)` — sine-scaled RGB frames for DualSense (25 Hz, 2.5 s).
- Extend `PadWriter::open` to take the exact caps length (fix `max(48)` for DS4 USB; keep
  ≥48 floor only for DualSense). Test: 32-B write path doesn't pad.

**Step 2 — `crates/windows/src/ffi.rs`** — `BluetoothFindFirstRadio` +
`DeviceIoControl` + `CloseHandle` (exists) + `BLUETOOTH_FIND_RADIO_PARAMS` +
`IOCTL_BTH_DISCONNECT_DEVICE (0x41000c)` + `bt_disconnect_device(addr_le8) -> bool`
(reversed-byte address packing; unit-test the byte packing only). Used for DS4 BT
power-off and the DualSense fallback. No new deps (hand-rolled FFI house style).

**Step 3 — `crates/windows/src/config.rs`** — `PadsCfg.pad` map + `style`; `validate_pads_cfg`;
serde round-trip tests incl. quoted identity keys and `#rrggbb` parsing.

**Step 4 — `crates/windows/src/pipe.rs`** —
- `PadSnapshot` new fields; `Status.ignored_pads`; `pipe::IGNORED`; `pipe::PAD_CTLS`
  registry `(identity, Arc<PadCtl>)` beside `PADS`; `PadCtl { writer: Mutex<PadWriter>,
  req: Mutex<Vec<PdVerb>>, identifying: AtomicBool }` (`PdVerb::Disconnect|Identify|Rumble{..}`).
- `dispatch` arms for the four commands: validate identity → enqueue → reply. Tests:
  dispatch-level JSON handling with a fake PadCtl (no hardware): unknown pad → error
  event; snapshot fields serialize with defaults.
- `collect_status`: merge `RUNNING_CFG` name/color into snapshots; expose ignore set.
- `do_reload`: diff `[pads.pad]` + `style` → report `applied` (readers pick up on tick).

**Step 5 — `crates/windows/src/bin/mdrv-ds.rs`**
- `pad_reader`: build + register `PadCtl`; in the existing 500 ms tick, resolve style
  (auto-slot color from `configured_p1()` order + name) and write when hash changed;
  handle `PdVerb` each loop iteration: `Disconnect` executes §4 **on this thread** then
  breaks to the existing cleanup; `Identify`/`Rumble` run via a small PadCtl worker
  thread that takes the writer mutex (so the reader loop never blocks on BT writes).
  Unregister PadCtl in cleanup.
- Enumeration loop: skip identities in `IGNORED`.
- Verb helpers `do_pad_disconnect` (BT/USB branch + verify window), shared by pipe
  dispatch.
- `usb_routing_loop`: no behavior change; add a comment + unit test asserting the
  reassert report carries no lightbar/flag1 authority (guards the merge rule).
- `bt_verb`: add `poweroff`, `identify`, `ds4-lightbar r g b` subcommands — this is the
  **hardware verification harness** before the wire/GUI work.

**Step 6 — `crates/windows/gui/src/lib.rs`**
- Mirror new `PadSnapshot`/`Status` fields (Option/Default-tolerant).
- `Cmd` enum + pump JSON: `PadDisconnect(id)`, `PadIdentify(id)`, `PadRumble(id, w, s)`,
  `PadEnable(id)`; reader-side event matches for `pad-*` replies + toast on error.
- Config helper `upsert_pad_section(cfg, identity, key, value)` (find/create
  `[pads.pad."id"]` header, format-preserving like `set_toml_key`) + validation before
  write; test: write→parse→edit→parse round-trip with dotted/quoted keys.
- Replace `pads_card` with `pads_screen` per §6 (cards row, selected pad, action chips,
  confirm flow state, swatches, ignored card, footer hints); extend
  `pads_survive_the_wire` for the new fields; add a confirm-flow state-machine test.

**Step 7 — hardware pass [HW]** (run once, before calling the verbs done): DualSense BT
power-off (CRC ladder), DualSense lightbar after the 0x04 fix, DS4 lightbar/blink USB+BT,
DS4 IOCTL power-off, feature 0x09 MAC read on BT, DS4 32-B writer on USB, slot re-color
latency. Capture before/after `nsh test examples/counter/App.tsx --trace` is unaffected
(daemon-only change; still run the standard checks: `cargo test --workspace`,
`cargo +nightly fmt --all`, `cargo clippy --workspace --all-targets`, plus
`cargo clippy -p nsh-platform-windows …` if platform crates are touched — they are not).

---

## 8. Risks & mitigations

| # | Risk | Mitigation |
|---|---|---|
| R1 | 2 s enumeration loop re-attaches a disconnected/ignored pad | Ignore-set gate checked before spawning `pad_reader`; removal only via `pad-enable` |
| R2 | DualSense 0x08 ignored by pad/clones; CRC seed 0x53 vs 0xA3 | 3 s alive-check → `ok:false`; IOCTL_BTH_DISCONNECT_DEVICE fallback verb; CRC ladder [HW] test |
| R3 | Reader thread races disconnect cleanup | Disconnect always executes on the pad's own reader thread (PadCtl request); pipe thread only enqueues |
| R4 | Lightbar writes clobbered by routing loop or game | Verified flag isolation (reassert = flag0 0x80 only); single `PadCtl` writer mutex per pad; `style="off"` escape hatch |
| R5 | Pad identity is a USB port id → config row orphans on replug | "port id" badge; re-pick flow; identity aliasing deferred (Later) |
| R6 | `PadWriter::open` forces ≥48 B → DS4 USB 32-B writes fail | Exact caps length in Step 1; DS4 verbs gated on it |
| R7 | DS4 BT 0x11 CRC mistakes brick nothing but do nothing | Fixtures from DS4Windows/Chromium/kernel; keep repo's proven 0xC0+`put_crc` path |
| R8 | DualSense USB output 48 B vs kernel-declared 63 B | Repo's 48-B writes are field-proven (audio path); keep 48; revisit only if a write fails |
| R9 | Steam Input / DS4Windows fight for LEDs | Badge external owners (nice-tier); document; user-level fix is closing them (HidHide detection later) |
| R10 | `do_reload` reports wrong applied/pending for pad tables | Per-key diff of `[pads.pad]` + tests; readers apply on their own tick so "applied" is honest |
| R11 | v1 GUI ↔ v2 daemon / old daemon + new commands | Additive serde-default fields; unknown-cmd → `error` event → GUI toast, no crash |
| R12 | BT identify/rumble burst desyncs the pad (padded writes) | All verb writes go through the same exact-length `PadWriter`; worker takes the mutex so no interleave |

---

## 9. Needs-hardware checklist ([HW] summary)

1. DualSense BT feature 0x08 power-off on Windows/BTHENUM (47 B seed 0x53; ladder §1.3).
2. DualSense lightbar applies with flag1 0x04 (post-fix) on USB and BT.
3. DS4 BT IOCTL disconnect powers the pad off, no unpair, on the user's radio/driver.
4. DS4 feature 0x12 (pairing info) MAC layout under BTHENUM for the IOCTL address.
5. DualSense `led_brightness` scope (player+mic) and values 0/1/2.
6. DS4 USB 32-B output writes accepted (post `max(48)` fix).

## 10. What shipped

- **Wire (§3):** all four `pad-*` commands, the additive `PadSnapshot` fields and
  `Status.ignored_pads`; `pipe::PAD_CTLS` / `pipe::IGNORED` registries; no PROTO bump.
- **Panel:** list cards with lightbar color dot, transport / charge / blinking badges
  and battery meter; a separate "Ignored pads" section with Re-enable; per-pad detail
  with Make P1, Identify, Rumble, Rename (value sheet, 24 chars) and lightbar swatches
  (Auto / Blue / Red / Green / Pink / White / Off + Custom hex); two-step Disconnect
  (arms 5 s, Keep cancels). The Now screen shows P1's lightbar color as an accent
  strip under the tiles.
- **Notices:** pad connect / disconnect / re-enable plus one low-battery warning per
  dip push from the daemon under the `[notify]` section, configured live from the
  dashboard's System tab; see `crates/windows/docs/70-gui.md` ("State-change notices").
- **Lightbar tuning:** per-pad DualSense LED brightness (0 dim / 1 medium /
  2 bright, default 2) and player-LED override (auto = slot pattern, or 0–7)
  number rows on the Pads detail; they write the `[pads.pad."id"]` keys
  `brightness` / `pattern` and ride the 500 ms style tick.
- **Still open:** §9 hardware pass (one DualSense + one DS4), item 8 remainder,
  item 10, the Later list.

---

## 11. Sources

- Linux `hid-playstation.c` (DualSense + DS4 structs, flags, CRC, player LEDs/patterns,
  DS4 blink units, DS4 default player colors, hw_control semantics):
  https://github.com/torvalds/linux/blob/master/drivers/hid/hid-playstation.c
- `dualsensectl` (power-off feature 0x08, seed 0x53, flag tables, trigger modes,
  lightbar_setup, player-LED table incl. 6/7, audio_flags bits):
  https://github.com/nowrep/dualsensectl/blob/main/main.c
- `libdualsense` (same 0x08/seed-0x53 lineage):
  https://github.com/leahanderson1/libdualsense/blob/main/dualsense.h
- DS4Windows (Jays2Kings, branch `jay`) `DS4Device.cs` — `DisconnectBT()` IOCTL method,
  BT/USB output writes, rumble auto-stop:
  https://raw.githubusercontent.com/Jays2Kings/DS4Windows/jay/DS4Windows/DS4Library/DS4Device.cs
- Ryochan7/DS4Windows issue #2870 (Disconnect BT powers the DS4 off):
  https://github.com/Ryochan7/DS4Windows/issues/2870
- PSDevWiki DS4-BT (0x11 table, volumes, CRC, sample report):
  https://www.psdevwiki.com/ps4/DS4-BT (direct fetch is 403 for bots; read via mirrors)
- Fandom DS4 data structures (hw_control bitfields, 0x11 flags, poll-interval clamp):
  https://controllers.fandom.com/wiki/Sony_DualShock_4/Data_Structures
- Chromium `dualshock4_controller.cc` (BT rumble bytes, volumes, CRC over 74 B):
  https://chromium.googlesource.com/chromium/src/+/HEAD/device/gamepad/dualshock4_controller.cc
- PyDualsense output_report.py + hid_protocol.md (0x31 layout, brightness values,
  trigger modes): https://github.com/Rajsoni03/PyDualsense/blob/main/pydualsense/protocol/output_report.py
- librecorsa `dualsense-protocol.ts` (flag1/flag2 bit tables, CRC seed 0xA2):
  https://github.com/librecorsa/librecorsa/blob/main/src/lib/input/dualsense-protocol.ts
- ds4u (Rust; flag names incl. `VIBRATION_ATTENUATION_ENABLE 1<<6`):
  https://deepwiki.com/deadYokai/ds4u/3.1-hid-reports-and-device-control
- ds5-native protocol.md (report size table per transport, common-block offsets,
  audio path bits): https://github.com/iamkaf/ds5-native/blob/main/docs/protocol.md
- iw4x `src/Controller/Driver/OutputReport.cpp` (independent DS4+DS constants; flags
  0x04/0x10/0x02/0x01; trigger block offsets): https://github.com/iw4x/iw4x
- HIDMaestro issue #80 (0x31 tag vs flag framings, identical CRC):
  https://github.com/hifihedgehog/HIDMaestro/issues/80
- eddeeh/dualsense-ps5-mitm PROTOCOL.md + DualSense.h (feature sizes off the USB
  descriptor: 0x08 → 48 B; `08 02` observed dropping a pad's BT link; 0x09 MAC layout):
  https://raw.githubusercontent.com/eddeeh/dualsense-ps5-mitm/main/PROTOCOL.md
- Fandom DualSense report tables (feature 0x08 "State 1=ON 2=OFF"; 0x80 test channel):
  https://controllers.fandom.com/wiki/Sony_DualSense
- PSDevWiki DualSense HID Commands (0x80 "power charge off" — rejected path):
  https://www.psdevwiki.com/ps5/DualSense_HID_Commands
- ds4drv (pre-CRC-era output writes, flash units): https://github.com/chrippa/ds4drv
- the.al DS4 RE part 2 (DS4 feature SET 0xA0/0xA1/0xA2 — rejected power-off path):
  https://blog.the.al/2023/01/02/ds4-reverse-engineering-part-2.html
- Repo code (all offsets cross-checked): `crates/windows/src/{bt,jack,pad,pipe,config,buttons,ffi}.rs`,
  `crates/windows/src/bin/mdrv-ds.rs`, `crates/windows/gui/src/lib.rs`,
  `docs/pad-profiles-plan.md`.
