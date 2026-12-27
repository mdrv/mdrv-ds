# Pad profiles: DualShock 4 alongside DualSense, then multi-pad

Status: plan (not yet implemented). Target: the Windows daemon crate (`crates/windows`).
Desk hardware during planning: DualSense (PID 0CE6) on Bluetooth, DualShock 4 v2
(PID 09CC) on USB. No DS4 Bluetooth device is available, which gates Phase 3.

Today the daemon supports exactly one DualSense: `pad::lower_matches` accepts only
`vid_054c + pid_0ce6`, the main loop (`bin/mdrv-ds.rs` ~1226-1375) services one pad
inline (a second pad is never read while one is connected), and `Status` carries a
single `pad: bool` + `transport`. Per-connection state lives in loop locals
(`JackLatch`, `TouchState`, `TouchCfg`, nav); global state is one chords engine, one
BT audio sink, `pipe::BATTERY`, `jack::JACK_STATE`. The in-game shim (`asi.rs`) and
`Transport::from_path`'s `&mi_` heuristic complete the DualSense-shaped picture.

## Design decisions

1. **`PadModel { DualSense, DualShock4 }`** (Copy enum), decided only from the path's
   PID at enumeration time. Unknown Sony PIDs are rejected and logged — no generic
   probe: the write layer (CRC'd BT reports, feature opcodes) is unsafe to fire at an
   unmodeled device.
2. **One normalized frame.** New `frame.rs`: `InputFrame` (buttons mask, hat 0-7 with
   8 = neutral, sticks, analog L2/R2, `fingers: [Option<TouchPoint>; 2]`, touchpad
   click, battery, `jack_detect: Option<bool>`, frame counter) and
   `parse(model, buf) -> Option<InputFrame>`. `buttons.rs` keeps the DualSense arm; a
   new `ds4.rs` gets the DS4 arm plus the 0x05/0x11 output builders.
   No trait objects (per-frame allocation, lost exhaustiveness) and no offset tables
   (the models differ structurally, not just numerically). `deadzone.rs` stays
   raw-byte: it serves the shim and monitor display, which remain DualSense-only.
3. **Consumers take `&InputFrame`**: `chords::Engine::step`, `nav::Nav::step`,
   `mouse::TouchState::step` (already model-blind), `JackLatch` (already
   `Option<bool>`-fed). `shape_of` cannot disambiguate DS4-USB — DS4-USB is also a
   64-byte `0x01` report with different offsets, so model-driven parse is mandatory
   before any DS4 bytes reach the parser.
4. **Transport by path form, not `&mi_`.** `Transport::from_path` matches the path
   shape (`hid#vid_…` = USB, `hid#{00001124-…}_vid&…` = BTHENUM). DS4 v1 (05C4) is a
   single-interface USB device with no `&MI_` token and would misclassify today.
5. **Shim isolation is a hard gate.** `asi.rs` calls `pad::lower_matches` directly
   (`asi.rs:567-577`) — the same predicate drives enumeration and shim handle
   tracking. Widening the PID table without splitting it would make the shim IAT-track
   DS4 handles and run DualSense-shaped transforms (wrong report shape, garbage jack
   bytes, phantom chords) into whatever game opens the DS4. `lower_matches` splits into
   `model_from_path()` (enumeration) and a DualSense-only predicate (shim), with a
   negative test: a 09CC path is never shim-tracked.

## Phases

### Phase 0 — predicates and transport (small; may ride in the Phase 1 PR)

- `Transport::from_path` form-based rewrite + tests built from a **captured** BTHENUM
  device path (not an invented string).
- `lower_matches` → `model_from_path()` + DualSense-only shim predicate; negative test
  for the shim. DualSense behavior byte-identical.

### Phase 1 — DS4 over USB

- PID table (`09cc`; `05c4` deferred to backfill), `PadInfo.model`.
- `frame.rs` + consumer port; DS4 USB input parse; DS4 `0x05` output builder
  (rumble + lightbar — cheapest output test vector).
- **Write-path gates** — every DualSense-shaped write must be provably off for a DS4:
  - `usb_routing_loop` (per-connection USB branch writes 48 B `0x02` engage reports
    every 2 s — wrong report ID for DS4): gate on model.
  - `usb_forward_loop` (opens the first pad's UAC endpoints when routed to USB): gate.
  - `spawn_keepalive`: DS4 USB needs none (the kernel never writes periodically to a
    USB DS4; a second writer would race the game's lightbar writes). Cut, not gate.
  - `sink::run` / `find_output_pad`: DS4 never owns audio (also Phase 2 policy).
  - `jack::feed_report`: DS4 parse must yield `jack_detect == None` — stated
    invariant + test (feeding DS4 status bytes as jack bits latches garbage).
  - `calibrate` and `bt` verbs grab `pads[0]` and fire DualSense feature opcodes:
    **block, don't build** — refuse non-DualSense pads with a clear error.
- `Status` gains an additive `model` field (no PROTO bump — the GUI mirror has no
  `deny_unknown_fields` and `Default` covers both directions; verified).
- Interim both-pads behavior: `find_pads` sorts by path, and USB paths sort before
  BTHENUM paths while `pid_09cc` < `pid_0ce6` stringwise — **the DS4 wins every
  combination**. Mitigation for this phase only: DualSense-preferred lookup
  (`find_dualsense().or(first)`); removed in Phase 2.
- Exit criteria: hardware-verified against the desk's DS4 v2 via `buttons`/`monitor`
  dumps; fixture frames captured from the live pad; zero DualSense-shaped writes to a
  DS4 demonstrated.

### Phase 2 - multi-pad (implemented, protocol v2)

Additions over the plan text:

- Identity: `HidD_GetSerialNumberString` first; pads that expose no
  serial (this DS4) fall back to the transport-stable path instance
  segment (`8&3b24c1c1&0&0000` style, `&` kept - it is config-safe
  inside a quoted TOML string).
- One reader thread per pad (`pad_reader`) with per-pad `TouchState`,
  `JackLatch` and touch tuple; the chord engine and nav stay shared
  globals (one chords config, one launcher).
- Registry: `pipe::pad_connected/pad_disconnected/pad_battery`;
  `collect_status` builds `pads: Vec<PadSnapshot>` in player order and
  binds the singular fields to P1, so the old consumers keep working.
- Player order: `[pads].p1` (identity match, unknown/empty =
  first-connected), re-evaluated on every 500 ms tick - a Make-P1 flip
  is a config write + reload, no reconnect. Cursor owner (P1) gates
  mouse movement; audio/jack stay DualSense-USB-first
  (`pipe::is_audio_pad`).
- `Status.pads` + PROTO 2 + the dashboard Pads card (Make P1 chip)
  shipped in lockstep; singular fields stay additive via
  `#[serde(default)]`.

- Per-pad reader threads; per-pad instances of `TouchState`, `JackLatch`, chord
  engine (two pads chord independently — intended semantics), keepalive state.
- Per-pad-keyed globals: `pipe::BATTERY`/volume/shot setters need an index or path
  key; `JACK_STATE` and `Status.jack` bind to the **audio pad** (first-found
  DualSense — same rule as `find_output_pad`).
- `Status.pads: Vec<PadSnapshot>` replaces `pad: bool` **with PROTO → 2 and the GUI
  in the same commit** (lockstep is structural: one repo, one release). Pre-bump
  check: confirm the GUI surfaces the existing version-mismatch error instead of
  silently retrying.
- Cursor arbitration: the **P1 pad** drives the mouse; non-primary pads'
  `TouchState` output is **suppressed**, not merely spawned. Default P1 =
  first-connected.
- **Player order** (user-facing P1/P2 selection): a stable per-pad identity (HID
  serial number via `HidD_GetSerialNumberString`, falling back to the transport-
  derived stable part of the path — the BTHENUM instance carries the controller's BT
  MAC, the USB instance its physical port) selects which pad is P1 from config:
  `[pads] p1 = "<serial>"`; pads not listed keep discovery order (P2, P3…).
  Re-ordering is a config write + hot reload (`edit_and_reload` path) — assignment
  is evaluated per tick, so swapping P1/P2 takes effect instantly, **without
  powering off or reconnecting anything**. What P1 controls: cursor ownership,
  audio/jack ownership when two DualSenses are present, GUI/tray/`status` listing
  order, and (backfill) shim hook order. UI: a "Make P1" control per pad on the
  dashboard (tray submenu later). This is the one deliberate config addition in
  Phase 2 — a single scalar key, not a per-pad config system (see non-goals).
- Interim DualSense-preferred ordering removed.
- GUI dashboard can list pads in a trailing GUI PR; don't couple it to the daemon
  gate.
- Exit criteria: DS4-USB + DualSense-BT connected simultaneously on this desk —
  input, touch, chords, battery correct per pad; audio and jack untouched.

### Phase 3 - DS4 over Bluetooth (implemented)

Additions over the plan text:

- `Shape::Ds4Bt`: 78 B 0x11, admitted by CRC-32 (seed 0xA1 over
  [0..74], LE at the tail) inside `shape_for` — a bad CRC drops the
  frame, so feature replies and corrupted reads never masquerade as
  input. The unverified EnableHID gate bit is NOT checked; the CRC is
  the authority. (No disconnect counter — cut per review.)
- The state block sits 2 bytes after USB: face/shoulders/PS at
  7/8/9, triggers 10/11, sticks 3..7, battery 33, touch count 35,
  packets from 36 (4 max, last wins), extents 1920×942.
- Keep-alive: `bt::ds4_keepalive_report()` — 78 B 0x11, [1] = 0xC0,
  CRC-32 seed 0xA2 — every 2 s (`pad::spawn_keepalive` is model-aware;
  DS4 USB still gets no writes).
- jack-detect stays DualSense-only (`Shape::Ds4Bt => None`); audio
  policy unchanged (DualSense USB first).
- Live-verification pending on hardware: battery packing and touch
  extents against `buttons --bt` dumps; keep-alive cadence.

- Input: 78-byte `0x11`, state block = USB +2. Gate `[1] & 0x80` is **unverified**
  (ebiten checks it, the kernel does not) — verify by live dump. CRC:
  `crc32_seed(0xA1, frame[0..74])` vs `frame[74..78]` (BTHENUM strips the `0xA1`
  transport byte — same reconstruction `jack.rs` already does). On mismatch: drop +
  log the frame; rely on the existing read-error reconnect path. No disconnect
  counter (DS4Windows machinery with no pad-health tracking to build on).
- Pre-connect reports: until the first output report, a DS4 BT sends 10-byte `0x01`
  minimal frames — dropped by the gate; fine because output fires at connect.
- Output: `0x11` 78 B builder — `[1] = 0xC0` is **unverified** (kernel default is
  `0xC4`, 4 ms poll interval; `0xC0` = HID|CRC + 1 ms), `[3]` flags, `[6]/[7]`
  motors, `[8..10]` RGB, CRC seed `0xA2` mandatory — no CRC-less BT writes ever.
- Keepalive: the kernel sends exactly one output at init and nothing periodic; a
  periodic keepalive is **not** implemented unless the live dump shows a need
  (DS4Windows idles pings — verify first). Ship experimental until verified.
- If a DS4 BT device arrives, this phase re-runs the Phase 1 exit ritual against it.

### Backfill (optional, any time)

DS4 v1 (`05c4`), wireless dongle (`0ba0`; status1 bit 2 = no-pad-paired check),
shim DS4 hooking (needs the frame seam in `asi.rs` + new `deadzone` arms).

## DS4 protocol reference (absolute byte offsets, report ID included)

| | USB (64 B, `0x01`) | BT (78 B, `0x11`) |
|---|---|---|
| sticks | 1-4 | 3-6 |
| hat (low nibble) + face | 5 | 7 |
| shoulders / clicks / share / options | 6 | 8 |
| PS (0x01) + touchpad click (0x02) | 7 | 9 |
| L2 / R2 | 8-9 | 10-11 |
| battery (capacity low nibble, cable bit 4) | 31 | 33 |
| touch packet count | 33 | 35 |
| touch packets (9 B each: ts + 2×4 B fingers) | 34… (up to 3, take **last**) | 36… (4, take **last**) |

Finger bytes: counter (bit 7 = finger absent), 24-bit LE — low 12 = x, high 12 = y.
Extents 1920 × 942 (kernel `DS4_TOUCHPAD_HEIGHT`; re-check max y against the live
dump). Battery kernel mapping: capacity × 10 + 5, 11 = full. CRC seeds shared with
DualSense: input `0xA1`, output `0xA2`, feature `0xA3` (existing `crc32_seed`).

## Non-goals

DS4 SBC audio (HID 0x12-0x19 — its own protocol universe), clone/aftermarket pads,
per-pad config (flat upsert + reload diffing would need a redesign; global knobs
stay), gyro consumers, per-model calibration, DS4 USB keepalive, CRC-failure
disconnect counters.

## Sources

PSDevWiki DualShock 4 (USB / BT) pages; Linux `hid-playstation.c` (layouts, CRC
seeds, battery, touch extents); Chromium `dualshock4_controller.cc`; DS4Windows
(exact-length BT writes, CRC policy, clone flags); ebiten controller package (touch
last-packet-wins, gate bit). Protocol facts marked unverified above are re-checked
against live dumps before the code that depends on them lands.
