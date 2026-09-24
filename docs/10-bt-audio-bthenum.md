# Native-Bluetooth audio over BTHENUM — mechanism, rates, and the 0xFE fix

Date: 2026-09-05. Companion: [00-overview.md](00-overview.md),
[20-dead-ends.md](20-dead-ends.md). Protocol reference: mdrv-ds (Linux)
`src/audio.rs` + `E:\@\x\m\v270\mdrv-ds\10-haptics-over-bluetooth.md`.

## 0. What was proven possible (and why it was ever in doubt)

The DualSense's BT audio path is Sony's audio-in-HID protocol: no A2DP,
no audio-class device — speaker/jack audio rides **inside HID output
reports** on the L2CAP interrupt channel, as Opus CBR frames packed into
combined 0x36 reports. The PS5 does this; mdrv-ds (Linux) does it from
userspace over self-owned L2CAP. The Windows question was whether the
**Microsoft stack (BTHENUM/hidclass)** could carry it:

- The pad pairs as a standard BT HID device; input flows via BTHENUM
  (78 B 0x31 reports — `\\?\hid#{00001124-...}_vid&0002054c_pid&0ce6#...`).
- Output reports go through hidclass `WriteFile` on the same collection;
  the stack adds the 0xA2 HIDP framing itself. Same bytes reach the pad.
- No PS5-auth/link crypto exists: the pad requires the *protocol*
  (feature probes, CRCs, TLV shapes, pacing), not a genuine console.

Answer: yes — validated end-to-end with FF16's music on the pad speaker
and jack, at the exact 93.75 fps cadence, zero drops, and clean input.

## 1. Rate model (mdrv-ds parity, re-validated)

- Pad DAC: **45 kHz** (not 48k). Content must be **resampled 48k→45k**
  before encoding, packed as 480-sample Opus frames, sent every
  **10.667 ms** (480/45000). Pitch and wall-clock duration then land true.
  (A lone pitched test tone initially sounded "wrong/distorted"; real
  music at this model is smooth and correctly pitched — trust content,
  not lone sines, for rate validation.)
- Opus CBR 160 kbit/s = exactly 200 B per 10 ms frame (bitrate must be a
  multiple of 800; 96k → 120 B also works and shrinks airtime).
- Write latency through hidclass: ~0.5-0.7 ms avg, p95 ~0.7 ms — ~6% of
  the frame budget. BTHENUM has ample headroom at 398 B × 93.75 Hz.

## 2. Session discipline

Order matters on stream start/stop:

1. (optional, unverified necessity) session INIT 0x32 — vds/L2CAP parity;
   the Windows streams work without it; `bt tone --no-init` exists.
2. **Volume unlock 0x31**: valid_flag0 = 0x10|0x20|0x40|0x80, headphone
   volume ≤0x7F, speaker path bytes per target (speaker=0x50 + preamp 5,
   jack=0x40) — else the jack stays silent on PC-paired pads. Re-assert
   every ~2.7 s (every 256 frames), idempotent.
3. Stream 0x36: control TLV `0x91/07/FE` (see §4), state TLV `0x90/63`
   (47 B common state zero-extended), haptics TLV `0x92/64` (zeros until
   R1), audio TLV `0x93|0x96` (speaker/jack) + 200 B Opus, CRC-32.
4. **On stop: recovery burst** — 10 idle CRC'd 0x31 state reports. An
   abrupt stop leaves the pad expecting 0x36 cadence and can wedge its
   input path until power-cycle.

Routing: with a headset plugged the pad auto-routes to the jack, but the
speaker-path volume bytes act as **forced speaker** (Linux
`speaker = true` parity) — `--speaker` plays through the internal speaker
even with the jack occupied.

## 3. Host-side source (why VB-CABLE)

This machine has no other audio device (the USB-cabled DualSense *was*
the sound card). The WASAPI loopback-of-default-render design fails on
VB-CABLE (delivers one stale silent packet, then GetBuffer errors) — the
cable's canonical consumption side is its **CABLE Output capture
endpoint**. The sink enumerates active capture endpoints and prefers one
named "CABLE Output"; loopback remains as a fallback for real hardware.

## 4. THE root-cause fix: control TLV 0xFF → 0xFE

The vds/mdrv-ds 0x36 control TLV uses `r[4]=0xFF` ("audio sections
enable — mic included; vdsd always sends this"). Over BTHENUM this makes
the pad emit **one echo/mic-uplink frame per 0x36 report** (~94/s) on the
interrupt channel. BTHENUM delivers those frames to every reader; FF16
parses them as input → **phantom button presses** (a held d-pad up),
correlating exactly with audio playback.

`r[4]=0xFE` (the 0x35 ladder value) suppresses the echo stream entirely:

| r[4] | echo frames (12 s) | audio |
| ---- | ------------------ | ----- |
| 0xFF | ~1100              | works |
| 0xFE | 0                  | works identically |

`[bt] no_mic = true` (default) / `bt audio --no-mic`. The tradeoff: no
mic uplink — which nothing consumes today. Parked future work: mic over
BT = 0xFF + decoding the uplink frames (and accepting the echo traffic or
filtering harder).

## 5. Sequence families

One incrementing 4-bit seq per writer, shared across its 0x31 volume
reports and 0x36 stream frames (mdrv-ds Tone parity). The keep-alive
(when no audio runs) owns its own family. FF16's own 0x31 outputs are a
third writer the host cannot intercept — coexistence has not caused
observed problems, but single-writer discipline is why the daemon skips
keep-alive while its audio thread streams.

## 6. Haptics from the game's quad stream (real, not synthesized)

FF16 on Windows opens its haptics intent as RL/RR channels of a quad
AudioClient — but only when a ≥4-channel endpoint exists at launch (the
pad's UAC is USB-only; over BT the game falls back to stereo on the
default device). The pipeline:

1. **Default endpoint = "CABLE In 16ch"** (the 16-channel render variant
   VB-CABLE Pack45 installs) before the game launches. The game follows
   the default device and opens its quad stream there.
2. **Capture = process loopback of ffxvi.exe** (4 ch requested — extra
   channels stay silent on narrower sources, no fake upmix). This is
   device-independent: the virtual cable only exists to make the GAME
   go quad. The wasapi crate's `include_tree` flag has INVERTED
   doc-vs-code semantics — `true` is INCLUDE_TARGET_PROCESS_TREE and is
   required, `false` excludes the target (guaranteed silence).
3. **Split in the sink**: ch1/2 → resample → Opus (as before); ch3/4
   averaged to mono and box-averaged per output frame into the 64 s8
   samples of the 0x36 haptics TLV (~512 input samples → 64 buckets →
   ~6 kHz haptic rate, mdrv-ds parity). `[bt] haptics = true` (default),
   `haptic_gain` scales the PCM.

RE Engine opens its AudioClient ONCE per run: endpoint or channel-count
changes require a game relaunch. Stereo fallback (no 16ch endpoint, or
game launched before the switch) silently sends zero haptics — the
daemon waits for ffxvi.exe before streaming when haptics are on.

**Source lifecycle (the game-restart trap):** when ffxvi.exe exits, the
process-loopback channel DISCONNECTS — the sink distinguishes
"Empty" (no packets yet) from "Disconnected" (source dead) and ends its
stream with the recovery burst, and the daemon loop re-waits for a fresh
pid. A terminated process's loopback does not ALWAYS disconnect though —
sometimes it just delivers silent packets — so the sink additionally
polls the game pid every ~2 s and re-targets when it disappears or
changes. Before either check existed, a dead source looked like silence:
the sink streamed quiet 0x36s for its whole hour budget and the new game
process never got audio.

**Routing + live tuning:** `[bt] route = auto` (default) follows the
physical jack — the daemon read loop feeds a shared latch (BT detect
byte 55, see the A1 rule), the sink flips the Opus TLV tag (0x96/0x93)
and the embedded routing state per frame, and re-engages a routing 0x31
on transitions (`StateBlock::audio_route`, vds
`set_audio_out_stream_active` table: one-sided volume enables + path
bits). `[bt] volume` (perceptual curve) scales ONLY the audible amp —
the haptics TLV is separate by construction; `haptic_gain` tunes
haptics independently. Volume, route and gain hot-reload at the ~2.7 s
re-assert checkpoint. Over BT there is no mixer endpoint — `[bt] volume`
is THE loudness knob (unlike USB, where the Windows mixer owns the
shared amp register).

**Forward (Linux `speaker_output = "forward"` parity):** `[bt] forward
= true` + `forward_device` (friendly-name substring, empty = default
render). While the jack is EMPTY the game's music renders to that
endpoint (raw 48k stereo shared-mode stream) and the pad's Opus TLV
carries a pre-encoded silence frame — a valid 0x36 must keep flowing or
haptics would starve; with the jack plugged the music returns to the
pad and the forward endpoint goes quiet. Route flip is per-frame;
starting/stopping the feature needs a daemon restart.

**USB parity:** `usb_forward_loop` mirrors this over USB — game quad
captured via loopback, ch1/2 rendered to the external endpoint while
the jack is empty. Two differences: the pad's music muting happens via
the HID amp bytes (the routing loop forces the volume byte to 0 while
forwarding — haptics ride the native UAC channels and are untouched),
and the haptics themselves are native UAC on USB (the ch3/4 capture
data is discarded).

**Buffers = the fixed delay:** the forward endpoint buffer is
pre-filled at start and IS the music delay — with buffer duration 0
some USB DAC drivers hand out ~1 SECOND buffers. `[bt]
forward_buffer_ms` and `[usb] forward_buffer_ms` (defaults 40/25;
20-25 tunes tighter at slight crackle risk) set it explicitly; the
loopback capture uses a 20 ms buffer. The daemon holds
`timeBeginPeriod(1)` for its lifetime — the default ~15.6 ms Windows
timer granularity made sleeps overshoot, starving the feed loop
(crackles) and jittering the 0x36 cadence.
`forward-test <device> [seconds]` plays a tone through the exact
render path without the game.

## 7. Hazards, in one list

- Abrupt 0x36 stop → pad input wedge until power-cycle (PS ~10 s).
  Recovery bursts mandatory; never Ctrl+C a sink.
- CRC-less 0x31 output → input disruption. Always `put_crc`.
- Output reports are written at their **exact declared size** (78/334/398
  B) via `write()`; hidclass returns odd padded counts on BT collections
  that can panic `write_all`.
- The pad sleeps without host output traffic; keep-alive (USB 48 B 0x02 /
  BT 78 B 0x31+CRC, 2 s) or an active audio stream keeps it alive.
