# USB jack routing — making the 3.5 mm plug actually switch outputs

Date: 2026-09-05. Companion: [00-overview.md](00-overview.md),
[10-bt-audio-bthenum.md](10-bt-audio-bthenum.md),
[30-shim-and-input.md](30-shim-and-input.md). Linux reference:
`E:\@\x\m\v270\mdrv-ds\50-audio-sink-jack-routing.md` §5, §8.

## 1. The problem

Over USB, FF16 streams audio through the pad's native UAC endpoint
(FL/FR music + RL/RR haptics). Which transducer plays FL/FR — internal
speaker or 3.5 mm jack — is selected by the `audio_control` path bits in
the HID output state, and nothing on Windows maintains them. On a PS5 the
console watches the pad's jack-detect bit and re-routes; on Windows the
game hardcodes the speaker path, so plugging a headset changes nothing:
sound keeps coming from the pad speaker.

## 2. The wire facts

- **Jack-detect input bit**: USB input `0x01` byte **54** bit 0
  (BT `0x31` byte 56; common-block offset 53; vdsd
  `kUsbInputHeadsetOffset = 54` counts the USB report id). Bit 1 of the
  same byte is headset-mic plugged. Upper bits are scratch — the byte
  flutters (`0x65`, `0x64`, `0x11` seen plugged; `0x19` garbage right
  after unplug).
- **Path selector**: output-state byte 7 (`audio_control`) bits 5:4,
  mask `0x30`: `0x30` = X-X-R → internal speaker; `0x00` = L+R → jack.
  Full-report offset 8 on USB `0x02` reports (state starts at `[1..]`;
  the 63 B Edge-shaped `0x02` shares this).
- **Volume enables**: flag0 bits HP `0x10`, speaker `0x20`, mic `0x40`,
  audio-ctl `0x80`; volumes at state[4]/[5]/[6]; audio_control2 enable
  flag1 `0x80`, preamp at state[37]. Jack path wants HP enable SET /
  speaker enable CLEAR (both set = speaker bleeds over the headset);
  speaker path the reverse plus preamp 1.

## 3. The mechanism (three parts, all required)

1. **Daemon engage + heartbeat** (`src/jack.rs` + `usb_routing_loop`):
   on pad connect and every effective-route change, send a full engage
   report (volumes + path, both sides' enable bits explicitly one-sided);
   every 2 s send a minimal re-assert (path bits ONLY — see §6) which
   also serves as the USB keep-alive. `[usb] route` (`auto` default /
   `jack` / `speaker`, hot-reloaded) resolves the effective route:
   auto follows the physical latch, forced routes override it — engage
   fires on every effective-route change either way.
2. **Debounce** (`JackLatch`): the detect bit is noisy in both states;
   symmetric hysteresis fails both edges. Integrator per input frame:
   `+1` on high (cap 16), `−4` on low; arm at 16 (~25 ms high-dominant);
   disarm only after 800 ms with ZERO high frames. (A 20 %-low stream
   never arms — the flutter is sparser than that on real hardware.)
3. **Shim sticky path** (`hook_write_file`): FF16's own `0x02` output
   reports (48 B classic / 63 B Edge) carry the hardcoded speaker path
   and would fight the routing every report. The shim rewrites
   `report[8]` path bits to match the EFFECTIVE route (auto = physical
   latch, forced = `[usb] route`; game-dir config wins in the shim). The
   shim's latch is fed by the same input stream and the same integrator,
   so shim and daemon always agree under auto.

## 4. The Windows-specific constraint: second-writer safety

The Linux proxy RELAYED all game writes (single writer). On Windows the
daemon is a SECOND writer beside FF16 — and RE Engine issues trigger
effects ONCE per session. An engage report that claims rumble/trigger
validity (the Linux `STATE_INIT` shape, flag0 `0xFD`) with zeroed effect
bytes would kill in-game haptics until relaunch. Our reports carry ONLY
volume/audio-control authority (flag0 `0x10|0x40|0x80` jack /
`0x20|0x40|0x80` speaker, flag1 `0x80` speaker-only), so the pad keeps
the game's rumble/trigger state untouched. Re-asserts are minimal by the
same logic.

Sticky rewrite is USB-only on purpose: BT game writes carry a CRC over
the payload — a byte patch would corrupt it.

## 5. In-place buffer rewrite note

`WriteFile`'s lpBuffer is `*const`, but the rewrite happens in place on
the game's buffer: a stack copy would die before overlapped completion,
and report buffers are caller-writable by construction (they must live
until the write completes). One byte changes; the game never reads the
buffer back.

## 6. Main-audio vs haptics volume — the shared amp register

The HID volume bytes (state[4] headphone / state[5] speaker) scale ONLY
the audible FL/FR pair — the RL/RR haptic pair drives separate
voice-coil transducers and never passes that amp (empirically confirmed:
engaging the jack path mutes the speaker byte while haptics keep
working). Windows' mixer level for the pad's UAC endpoint lands in the
**same firmware register** (the UAC feature unit maps onto the FL/FR
amp), so there are exactly two writers and they fight if both active.

**Ownership model (learned the hard way):**

- **Runtime loudness = the Windows mixer.** Persistent, per-endpoint,
  haptics-safe. The daemon's 2 s heartbeat carries PATH BITS ONLY — any
  volume byte there stomps the mixer setting seconds after you release
  the slider ("loud while dragging, quiet after" was exactly this race).
- **`[usb] volume` = engage-time default only** (pad connect / jack
  edges), percent through a perceptual curve `byte = 127*cbrt(pct/100)`
  (50 → 101, 100 → 127 = register max = mixer 100%). The raw register is
  cube-law in perceived loudness: byte 50/100 ≈ 10% — do not confuse the
  scales. `curve = "linear"` opts into raw-byte semantics.

The routing loop re-reads the config every 2 s heartbeat, so edits apply
live — no daemon or game restart.

## 7. Verification

- Unit: report shapes, sticky idempotence, latch arm/disarm/flutters.
- Live: `daemon.log` lines `jack: latch -> true/false` on plug/unplug;
  engage/re-assert writes reopen on pad reconnect.
- End-to-end: FF16 over USB, music on speaker → plug headset → music in
  headset (speaker silent) → unplug → music back on speaker. Requires
  the shim build with `WriteFile` in the IAT patch set (game restart
  after `install`).
