//! 3.5 mm jack routing for the DualSense — Windows port of the Linux
//! proxy's USB relay mechanism (doc 50 §8).
//!
//! Over USB the pad's UAC endpoint carries FF/FL audio, but WHICH transducer
//! plays it (internal speaker vs headset jack) is selected by the HID output
//! state's `audio_control` path bits — and nothing on Windows maintains them:
//! games hardcode the speaker path (`0x30`), so plugging a headset changes
//! nothing. The daemon therefore
//!
//! 1. watches the pad's jack-detect bit (USB input `0x01` byte 54 bit 0,
//!    BT `0x31` byte 56 bit 0 — common-block offset 53),
//! 2. debounces it with the integrator from the Linux proxy (+1 per high
//!    frame capped at 16, −4 per low; arm at 16 ≈ 25 ms, disarm after
//!    800 ms with zero high frames — the raw bit flutters in BOTH states),
//! 3. sends an engage report on every edge (and pad connect), and
//! 4. re-asserts a minimal routing heartbeat every 2 s because the pad
//!    DROPS its audio-config whenever its UAC stream re-opens (USB
//!    alt-setting change, e.g. a game launching its quad stream).
//!
//! The shim additionally rewrites the game's own `0x02` output reports so a
//! hardcoded speaker path never overrides the physical jack (sticky path).
//!
//! Windows deviation from the Linux `usb_engage_report`: ours carries NO
//! rumble/trigger valid bits. On Windows we are a SECOND writer beside the
//! game (the Linux proxy relayed all game writes instead), and RE Engine
//! issues its trigger effects ONCE — a full-`STATE_INIT` engage with
//! zeroed rumble/trigger bytes would kill in-game haptics for the rest of
//! the session. Our reports claim only volume/audio-control authority.

use crate::buttons::{self, Shape};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Live jack state shared between the daemon's read loop (which runs the
/// latch) and the BT sink (which auto-routes audio). Updated on latch
/// transitions only.
pub static JACK_STATE: AtomicBool = AtomicBool::new(false);

/// Current jack state (convenience read).
pub fn jack_plugged() -> bool {
    JACK_STATE.load(Ordering::Relaxed)
}

/// USB input `0x01`: jack-detect byte (bit 0; bit 1 = mic plugged).
pub const USB_JACK_BYTE: usize = 54;
/// BT input `0x31`: jack-detect byte. Common-block offset 53 + 2 — the
/// Windows BTHENUM frame has NO `A1` HIDP prefix, so every Linux-frame
/// index (56 there) shifts down by one. Byte 56 here is a constant 00:
/// reading it makes the pad look permanently unplugged (dead-ends doc
/// §5, the off-by-one graveyard).
pub const BT_JACK_BYTE: usize = 55;

/// Path-selector bits (5:4) of `audio_control` (state byte 7): `0x00` = L+R
/// to the headphone jack, `0x30` = X-X-R to the internal speaker.
const PATH_MASK: u8 = 0x30;
const PATH_JACK: u8 = 0x00;
const PATH_SPEAKER: u8 = 0x30;

/// Jack-detect bit of an input report, if the report carries one.
pub fn detect_bit(report: &[u8], shape: Shape) -> Option<bool> {
    let idx = match shape {
        Shape::Usb => USB_JACK_BYTE,
        Shape::Bt => BT_JACK_BYTE,
        // A DS4 input frame has no jack-detect byte; offsets 53+ are
        // IMU data there, and reading one would latch garbage.
        Shape::Ds4Usb | Shape::Ds4Bt => return None,
    };
    report.get(idx).map(|b| b & 1 != 0)
}

/// Integrator debouncer (Linux proxy parity). The raw detect bit is noisy:
/// it flutters low while plugged and shows garbage highs right after
/// unplug, so symmetric hysteresis fails on both edges.
pub struct JackLatch {
    int: u32,
    latched: bool,
    last_high: Option<Instant>,
}

impl Default for JackLatch {
    fn default() -> Self {
        Self {
            int: 0,
            latched: false,
            last_high: None,
        }
    }
}

impl JackLatch {
    /// Feed one frame's detect bit; returns `Some(new_state)` on transitions.
    pub fn feed(&mut self, high: bool, now: Instant) -> Option<bool> {
        if high {
            self.int = (self.int + 1).min(16);
            self.last_high = Some(now);
            if !self.latched && self.int >= 16 {
                self.latched = true;
                return Some(true);
            }
        } else {
            self.int = self.int.saturating_sub(4);
            if self.latched
                && self
                    .last_high
                    .is_some_and(|t| now.duration_since(t) > Duration::from_millis(800))
            {
                self.latched = false;
                return Some(false);
            }
        }
        None
    }

    pub fn latched(&self) -> bool {
        self.latched
    }
}

/// Full engage report (pad connect + jack edges). Second-writer-safe:
/// volume/audio-control authority only, rumble/trigger bits untouched so
/// the game's haptics state survives. `vol` is percent (0-127); it scales
/// ONLY the audible FL/FR pair — RL/RR haptics never pass this amp.
pub fn usb_engage_report(jack: bool, vol: u8) -> [u8; 48] {
    let vol = vol.min(0x7F);
    let mut r = [0u8; 48];
    r[0] = 0x02;
    let s = &mut r[1..48];
    if jack {
        s[0] = 0x10 | 0x40 | 0x80; // HP vol + mic vol + audio-ctl enables, speaker bit CLEAR
        s[1] = 0x00; // audio-control-2 off on the jack path
        s[4] = vol; // headphone volume
        s[5] = 0x00; // speaker muted
        s[6] = 0x08; // mic volume default
        s[7] = PATH_JACK | 0x09; // path: headphones
        s[37] = 0x00;
    } else {
        s[0] = 0x20 | 0x40 | 0x80; // speaker vol + mic vol + audio-ctl enables, HP bit CLEAR
        s[1] = 0x80; // audio-control-2 enable
        s[4] = 0x00;
        s[5] = vol; // speaker volume
        s[6] = 0x08;
        s[7] = PATH_SPEAKER | 0x09; // path: speaker
        s[37] = 0x01; // audio_control2 (preamp)
    }
    r
}

/// Minimal re-assert heartbeat: PATH BITS ONLY. The pad's FL/FR amp
/// register is shared with the Windows mixer (UAC feature unit): any
/// volume byte here would stomp the user's mixer setting every 2 s
/// ("loud while dragging the slider, quiet after"). Runtime loudness is
/// mixer-owned; volumes are only written by the engage report at pad
/// connect / jack edges. Also serves as the USB keep-alive.
pub fn usb_reassert_report(jack: bool) -> [u8; 48] {
    let mut r = [0u8; 48];
    r[0] = 0x02;
    let s = &mut r[1..48];
    s[0] = 0x80; // audio-ctl enable only (path authority)
    s[7] = if jack {
        PATH_JACK | 0x09
    } else {
        PATH_SPEAKER | 0x09
    };
    r
}

/// Force the sticky path bits in a game-written USB `0x02` output report
/// (48 B classic, 63 B Edge-shaped - the common block starts at `[1..]` in
/// both, so the path byte is always `[8]`). Returns true when changed.
pub fn sticky_path(report: &mut [u8], jack: bool) -> bool {
    if report.first() != Some(&0x02) || report.len() < 9 {
        return false;
    }
    let want = (report[8] & !PATH_MASK) | if jack { PATH_JACK } else { PATH_SPEAKER };
    if report[8] == want {
        return false;
    }
    report[8] = want;
    true
}

/// Strip the volume register authority from a game-written USB `0x02`
/// output report: the headphone (0x10), speaker (0x20) and mic (0x40)
/// volume-enable bits of the audio-control byte. Games initialize the
/// pad with an early state report, which pins the AUX amp to the game's
/// own choice (max, in practice) until the user re-adjusts - the amp
/// register is shared with the Windows mixer, and runtime loudness
/// belongs to the daemon's engage reports and the user's mixer, never
/// the game. Rumble/trigger bytes are untouched (game authority), and
/// the audio-control enable (0x80) stays so the sticky path rewrite
/// keeps working. Returns true when a bit was cleared.
pub fn strip_volume_authority(report: &mut [u8]) -> bool {
    if report.first() != Some(&0x02) || report.len() < 2 {
        return false;
    }
    let stripped = report[1] & !(0x10 | 0x20 | 0x40);
    if report[1] == stripped {
        return false;
    }
    report[1] = stripped;
    true
}

/// Feed a latch from a raw report (input frames only — echo frames carry
/// garbage in the status bytes).
pub fn feed_report(
    latch: &mut JackLatch,
    report: &[u8],
    shape: Shape,
    now: Instant,
) -> Option<bool> {
    if !buttons::is_input_frame(report, shape) {
        return None;
    }
    detect_bit(report, shape).and_then(|high| latch.feed(high, now))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_volume_authority_spares_haptics_writes() {
        let mut r = [0u8; 48];
        r[0] = 0x02;
        // A game's init report claims headphone + mic volume authority.
        r[1] = 0x80 | 0x10 | 0x40;
        assert!(strip_volume_authority(&mut r));
        assert_eq!(r[1], 0x80);
        // Already clean: no change, no claim.
        assert!(!strip_volume_authority(&mut r));
        // Effect-only write without enables passes through untouched.
        r[1] = 0x00;
        assert!(!strip_volume_authority(&mut r));
        // Non-state reports (rumble 0x05) are not audio authority.
        let mut rumble = [0u8; 32];
        rumble[0] = 0x05;
        assert!(!strip_volume_authority(&mut rumble));
    }

    #[test]
    fn engage_flags() {
        let jack = usb_engage_report(true, 100);
        assert_eq!(jack[0], 0x02);
        assert_eq!(jack[1], 0x10 | 0x40 | 0x80); // speaker bit clear
        assert_eq!(jack[2], 0x00);
        assert_eq!(jack[5], 100); // state[4] hp vol
        assert_eq!(jack[6], 0x00); // state[5] spk muted
        assert_eq!(jack[8] & PATH_MASK, PATH_JACK); // state[7]
        let spk = usb_engage_report(false, 50);
        assert_eq!(spk[1], 0x20 | 0x40 | 0x80); // hp bit clear
        assert_eq!(spk[2], 0x80);
        assert_eq!(spk[6], 50);
        assert_eq!(spk[8] & PATH_MASK, PATH_SPEAKER);
        // neither report claims rumble/trigger authority
        for r in [&jack, &spk] {
            assert_eq!(r[1] & 0x0F, 0x00, "no rumble/trigger valid bits");
        }
    }

    #[test]
    fn reassert_minimal() {
        // Path bits ONLY - volume authority never rides the heartbeat or
        // it stomps the Windows mixer's setting of the shared amp register.
        let jack = usb_reassert_report(true);
        assert_eq!(jack[1], 0x80);
        assert_eq!(jack[1] & 0x30, 0x00, "no volume-enable bits");
        assert_eq!(jack[8] & PATH_MASK, PATH_JACK);
        assert_eq!(jack[5], 0); // state[4] hp vol byte untouched
        assert_eq!(jack[6], 0); // state[5] spk vol byte untouched
        let spk = usb_reassert_report(false);
        assert_eq!(spk[1], 0x80);
        assert_eq!(spk[1] & 0x30, 0x00, "no volume-enable bits");
        assert_eq!(spk[8] & PATH_MASK, PATH_SPEAKER);
    }

    #[test]
    fn sticky_flips_path_only() {
        let mut game = [0u8; 48];
        game[0] = 0x02;
        game[8] = 0xFB; // game template: speaker path + other bits
        assert!(sticky_path(&mut game, true));
        assert_eq!(game[8] & PATH_MASK, PATH_JACK);
        assert_eq!(game[8] & !PATH_MASK, 0xFB & !PATH_MASK);
        assert!(!sticky_path(&mut game, true)); // idempotent
        assert!(sticky_path(&mut game, false));
        assert_eq!(game[8] & PATH_MASK, PATH_SPEAKER);
        // non-0x02 / short buffers untouched
        let mut other = [0x31u8; 48];
        assert!(!sticky_path(&mut other, true));
        assert_eq!(other[8], 0x31);
    }

    #[test]
    fn latch_arms_and_disarms() {
        let mut l = JackLatch::default();
        let t0 = Instant::now();
        // flutter: mostly-high with occasional lows — must still arm
        // (the −4 per low erases 4 highs, so arm needs a sparse-low stream)
        for i in 0..40u64 {
            let t = t0 + Duration::from_millis(i);
            let _ = l.feed(i % 10 != 9, t);
        }
        assert!(l.latched(), "arms on high-dominant stream");
        // sustained silence disarms after 800 ms with zero highs
        let mut armed_at = None;
        let mut i = 0u32;
        loop {
            let r = l.feed(false, t0 + Duration::from_millis(2000 + u64::from(i) * 50));
            i += 1;
            if let Some(false) = r {
                armed_at = Some(i);
                break;
            }
            assert!(i < 40, "never disarmed");
        }
        assert!(!l.latched());
        // one garbage high does not re-latch
        for _ in 0..5 {
            assert_eq!(l.feed(false, t0 + Duration::from_secs(4)), None);
        }
        assert_eq!(l.feed(true, t0 + Duration::from_secs(4)), None);
        assert!(!l.latched());
    }

    #[test]
    fn detect_bit_offsets() {
        let mut usb = [0u8; 64];
        usb[0] = 0x01;
        usb[USB_JACK_BYTE] = 0x01;
        assert_eq!(detect_bit(&usb, Shape::Usb), Some(true));
        usb[USB_JACK_BYTE] = 0x00;
        assert_eq!(detect_bit(&usb, Shape::Usb), Some(false));
        let mut bt = [0u8; 78];
        bt[0] = 0x31;
        bt[1] = 0x01; // input frame
        bt[BT_JACK_BYTE] = 0x65; // upper bits are scratch
        assert_eq!(detect_bit(&bt, Shape::Bt), Some(true));
    }
}
