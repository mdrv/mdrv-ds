//! EXPERIMENTAL ??? DualSense-over-Bluetooth output + audio transport.
//!
//! Port of the mdrv-ds (Linux) BT dialect: report builders, CRC-32 with
//! 0xA2 HIDP seed, seq/counter families, and the 10.667 ms pacing clock.
//! Nothing here is wired into the daemon or the shim; everything is
//! opt-in through the `bt` CLI verbs.
//!
//! Transport notes:
//! - USB 48 B output report 0x02: [0]=0x02, state at [1..48], no CRC.
//! - BT 78 B output report 0x31: [0]=0x31, [1]=seq<<4, [2]=0x10 tag,
//!   state at [3..50], CRC-32 (seed 0xA2) at [74..78]. Written through
//!   hidclass WriteFile; the stack adds the 0xA2 HIDP framing itself.
//! - USB pads use this module fine for outputs (0x02 twin) ??? handy for
//!   testing state offsets without pairing.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

pub const REPORT_0X31: usize = 78;
pub const REPORT_0X36: usize = 398;
pub const REPORT_0X35: usize = 334;
pub const REPORT_0X39: usize = 547;
pub const REPORT_0X02_USB: usize = 48;
pub const OPUS_BYTES: usize = 200;
/// 480 samples @ 48 kHz source / 45 kHz pad DAC.
pub const SEND_INTERVAL: Duration = Duration::from_nanos(10_666_667);

// ---- CRC-32 (HIDP seed byte + payload, complemented) ??? mdrv-ds parity --

pub fn crc32_seed(seed: u8, data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for b in std::iter::once(seed).chain(data.iter().copied()) {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Extracts the 12-hex-digit Bluetooth MAC from a BTHENUM device path
/// instance (display order, e.g. `a453854cdafd`).
pub fn mac_from_path(path: &str) -> Option<u64> {
    let bytes = path.as_bytes();
    let is_hex = |b: u8| b.is_ascii_hexdigit();
    let mut i = 0;
    while i < bytes.len() {
        if is_hex(bytes[i]) && (i == 0 || !is_hex(bytes[i - 1])) {
            let mut j = i;
            while j < bytes.len() && is_hex(bytes[j]) {
                j += 1;
            }
            if j - i >= 12 && (j == bytes.len() || !is_hex(bytes[j])) {
                let s = std::str::from_utf8(&bytes[i..i + 12]).ok()?;
                return u64::from_str_radix(s, 16).ok();
            }
            i = j;
        } else {
            i += 1;
        }
    }
    None
}

/// Pulls a 48-bit MAC out of a pad identity: the DS4's and DualSense's
/// HID serial IS their Bluetooth MAC (e.g. `a453854cdafd`), which is
/// exactly the identity the daemon already tracks.
fn mac_from_identity(identity: &str) -> Option<u64> {
    let hex: String = identity.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if hex.len() < 12 {
        return None;
    }
    u64::from_str_radix(&hex[hex.len() - 12..], 16).ok()
}

/// Drops a Bluetooth pad's link. The MAC comes from the pad identity
/// first, then from the path: BTHENUM service-child interface paths
/// often carry NO MAC (Windows spawns `9&…&0000` instances next to the
/// MAC-bearing `…_C00000000` ones), which is why GUI Disconnect looked
/// like a no-op on DS4s. The ioctl itself fans out over every radio and
/// both byte orders (see [`crate::ffi::bt_disconnect_addr`]).
pub fn disconnect_bluetooth(identity: &str, path: &str) -> bool {
    match mac_from_identity(identity).or_else(|| mac_from_path(path)) {
        Some(addr) => crate::ffi::bt_disconnect_addr(addr),
        None => false,
    }
}

pub fn put_crc(report: &mut [u8]) {
    let n = report.len();
    let crc = crc32_seed(0xA2, &report[..n - 4]);
    report[n - 4..n].copy_from_slice(&crc.to_le_bytes());
}

// ---- DualShock4 output (0x11) --------------------------------------------

/// Output report length of the DualShock4 over Bluetooth (0x11 with
/// the CRC-32 tail).
pub const DS4_REPORT_0X11: usize = 78;

/// Zero-effect DualShock4 BT output report: [1] = 0xC0, the flag byte
/// every BT write carries, with the CRC-32 (seed 0xA2) at the tail.
/// Doubles as the BT keep-alive: a DS4 powers down without periodic
/// output traffic.
pub fn ds4_keepalive_report() -> Vec<u8> {
    let mut r = vec![0u8; DS4_REPORT_0X11];
    r[0] = 0x11;
    r[1] = 0xC0;
    put_crc(&mut r);
    r
}

/// Output report length of the DualShock4 over USB (report 0x05).
pub const DS4_REPORT_0X05_USB: usize = 32;

/// One DualShock4 output report with the common 10-byte block (flags,
/// motors, lightbar, blink). `transport` picks the envelope: USB 0x05
/// at [0] with the common block at [1..11]; BT 0x11 with [1]=0xC0
/// (HID|CRC32 hw control), [2]=audio control (zero) and the common
/// block at [3..13], CRC-32 at the tail. The block itself is
/// `valid_flag0, valid_flag1, reserved, motor_right, motor_left,
/// r, g, b, blink_on, blink_off` (kernel hid-playstation
/// `dualshock4_output_report_common`) — the reserved byte at offset 2
/// shifts the motors to base+3. Skipping it once put the lightbar on
/// the motors: color writes rumbled the pad. `usb_len` is the
/// collection's exact output report length (32 on DS4 v2; never padded
/// to 48). `blink` is (on, off) in 2.5 ms units, or None for steady.
pub fn ds4_report(
    transport: Transport,
    usb_len: usize,
    weak: u8,
    strong: u8,
    rgb: (u8, u8, u8),
    blink: Option<(u8, u8)>,
) -> Vec<u8> {
    let (mut r, base) = match transport {
        Transport::Usb => (vec![0u8; usb_len.max(DS4_REPORT_0X05_USB)], 1usize),
        Transport::Bt => {
            let mut r = vec![0u8; DS4_REPORT_0X11];
            r[1] = 0xC0;
            (r, 3usize)
        }
    };
    if transport == Transport::Usb {
        r[0] = 0x05;
    } else {
        r[0] = 0x11;
    }
    let mut flag0 = 0x03u8; // rumble + LED
    if blink.is_some() {
        flag0 |= 0x04;
    }
    r[base] = flag0;
    // [base + 1] is valid_flag1 (zero); [base + 2] is reserved.
    r[base + 3] = weak; // right motor (weak)
    r[base + 4] = strong; // left motor (strong)
    r[base + 5] = rgb.0;
    r[base + 6] = rgb.1;
    r[base + 7] = rgb.2;
    if let Some((on, off)) = blink {
        r[base + 8] = on;
        r[base + 9] = off;
    }
    if transport == Transport::Bt {
        put_crc(&mut r);
    }
    r
}

/// DualSense Bluetooth power-off feature report (0x08). 47 bytes at the
/// pad's feature length: [0]=0x08, [1]=0x02, zero body, CRC-32 seed 0x53
/// over everything before the 4-byte little-endian tail. USB pads never
/// get this report (soft-disconnect instead).
pub fn power_off_dualsense(feature_len: usize) -> Vec<u8> {
    let n = feature_len.max(47);
    let mut r = vec![0u8; n];
    r[0] = 0x08;
    r[1] = 0x02;
    let crc = crc32_seed(0x53, &r[..n - 4]);
    r[n - 4..].copy_from_slice(&crc.to_le_bytes());
    r
}

/// Identify pulse: `frames` RGB triples that fade the lightbar from
/// dim to full and back (25 Hz, ~2.5 s for 63 frames).
pub fn identify_pulse_frames(rgb: (u8, u8, u8), frames: usize) -> Vec<(u8, u8, u8)> {
    let n = frames.max(1);
    (0..n)
        .map(|i| {
            let t = i as f32 / n as f32;
            let s = 0.12 + 0.88 * (0.5 - 0.5 * (std::f32::consts::TAU * t).cos());
            (
                (rgb.0 as f32 * s) as u8,
                (rgb.1 as f32 * s) as u8,
                (rgb.2 as f32 * s) as u8,
            )
        })
        .collect()
}

// ---- Transport -----------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Usb,
    Bt,
}

impl Transport {
    /// From the device path FORM: BTHENUM interfaces carry the HID
    /// service GUID (`{00001124-…}`) in the path, raw HID paths do not.
    /// Never a device-instance substring: a single-interface USB pad
    /// (DS4 v1) has no `&MI_` token and would misclassify as BT.
    pub fn from_path(path: &str) -> Transport {
        let lower = path.to_ascii_lowercase();
        if lower.contains("{00001124-") {
            Transport::Bt
        } else {
            Transport::Usb
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Transport::Usb => "usb",
            Transport::Bt => "bluetooth",
        }
    }
}

/// First DualSense gamepad interface + detected transport. Audio and
/// feature writes are DualSense-only: a DS4 in the same session never
/// becomes the output pad (stable preference; discovery order kept
/// among DualSenses).
/// The BT sink speaks the DualSense output dialect only: a DS4 gets no
/// audio however many pads are connected. USB wins over BT (less
/// latency, no CRC gate).
pub fn find_output_pad() -> Option<(crate::pad::PadInfo, Transport)> {
    crate::pad::find_pads()
        .into_iter()
        .filter(|p| p.model == crate::pad::PadModel::DualSense)
        .map(|p| {
            let t = Transport::from_path(&p.path);
            (p, t)
        })
        .min_by_key(|(_, t)| *t != Transport::Usb)
}

// ---- 47-byte state block (dualsense_output_report_common) ---------------

pub const VF0_RUMBLE_R: u8 = 0x01;
pub const VF0_RUMBLE_L: u8 = 0x02;
pub const VF0_TRIGGER_L: u8 = 0x04;
pub const VF0_TRIGGER_R: u8 = 0x08;
pub const VF0_HP_VOLUME: u8 = 0x10;
pub const VF0_SPEAKER_VOLUME: u8 = 0x20;
pub const VF0_MIC_VOLUME: u8 = 0x40;
pub const VF0_AUDIO_CONTROL: u8 = 0x80;
pub const VF1_PLAYER_LEDS: u8 = 0x10;
/// Lightbar color enable (bit 2 of valid_flag1). Was wrongly 0x40, which
/// is vibration attenuation: lightbar writes never took effect.
pub const VF1_LED_COLOR: u8 = 0x04;
/// Vibration attenuation enable (bit 6 of valid_flag1).
pub const VF1_VIBRATION_ATTENUATION: u8 = 0x40;
pub const VF1_AUDIO_CONTROL2: u8 = 0x80;
pub const VF2_LED_BRIGHTNESS: u8 = 0x01;
/// Player-LED bit patterns for player slots 1..=5 (off outside that).
pub const PLAYER_LED_PATTERNS: [u8; 5] = [0x04, 0x0A, 0x15, 0x1B, 0x1F];

/// Player-LED bit patterns for explicit override values 0..=7
/// (dualsensectl numbering: 0 = off, 1..=5 the standard player patterns,
/// 6/7 the non-standard 0x11 / 0x0E shapes; from the kernel's player_ids
/// table).
pub const PLAYER_LED_PATTERN_BITS: [u8; 8] = [0x00, 0x04, 0x0A, 0x15, 0x1B, 0x1F, 0x11, 0x0E];

/// Bit pattern for an explicit player-LED override value (clamped to
/// 0..=7; see [`PLAYER_LED_PATTERN_BITS`]).
pub fn player_led_pattern_bits(v: u8) -> u8 {
    PLAYER_LED_PATTERN_BITS[(v as usize).min(7)]
}

/// Offsets inside the 47-byte common state block, per dualshock-tools'
/// verified DS5OutputStruct.pack() and mdrv-ds volume_report.
const O_RUMBLE_R: usize = 2;
const O_RUMBLE_L: usize = 3;
const O_HP_VOLUME: usize = 4;
const O_SPEAKER_VOLUME: usize = 5;
const O_MIC_VOLUME: usize = 6;
const O_AUDIO_CONTROL: usize = 7;
const O_TRIGGER_L_MODE: usize = 21;
const O_TRIGGER_R_MODE: usize = 22;
const O_TRIGGER_L_PARAM: usize = 23;
const O_TRIGGER_R_PARAM: usize = 33;
const O_AUDIO_CONTROL2: usize = 37;
const O_VALID_FLAG2: usize = 38;
const O_LED_BRIGHTNESS: usize = 42;
const O_PLAYER_LEDS: usize = 43;
const O_LED_R: usize = 44;
const O_LED_G: usize = 45;
const O_LED_B: usize = 46;

pub const TRIGGER_OFF: u8 = 0x00;
pub const TRIGGER_RESISTANCE: u8 = 0x21;
pub const TRIGGER_BOW: u8 = 0x22;
pub const TRIGGER_GUN_RIGID: u8 = 0x25;
pub const TRIGGER_GUN_AUTO: u8 = 0x26;

#[derive(Clone, Copy)]
pub struct StateBlock(pub [u8; 47]);

impl StateBlock {
    pub fn new() -> StateBlock {
        StateBlock([0u8; 47])
    }

    pub fn rumble(&mut self, left: u8, right: u8) -> &mut Self {
        self.0[O_RUMBLE_R] = right;
        self.0[O_RUMBLE_L] = left;
        self.0[0] |= VF0_RUMBLE_R | VF0_RUMBLE_L;
        self
    }

    pub fn lightbar(&mut self, r: u8, g: u8, b: u8) -> &mut Self {
        self.0[O_LED_R] = r;
        self.0[O_LED_G] = g;
        self.0[O_LED_B] = b;
        self.0[1] |= VF1_LED_COLOR;
        self
    }

    pub fn player_leds(&mut self, bits: u8) -> &mut Self {
        self.0[O_PLAYER_LEDS] = bits;
        self.0[1] |= VF1_PLAYER_LEDS;
        self
    }

    /// Player-LED pattern for a 1-based player slot (1..=5); 0 = off.
    pub fn player_led_pattern(&mut self, slot: usize) -> &mut Self {
        let bits = if (1..=5).contains(&slot) {
            PLAYER_LED_PATTERNS[slot - 1]
        } else {
            0
        };
        self.player_leds(bits)
    }

    /// LED brightness 0 (dim) ..= 2 (bright).
    pub fn led_brightness(&mut self, level: u8) -> &mut Self {
        self.0[O_LED_BRIGHTNESS] = level.min(2);
        self.0[O_VALID_FLAG2] |= VF2_LED_BRIGHTNESS;
        self
    }

    /// Lightbar only (no rumble, no player LEDs): a color refresh that
    /// leaves other outputs alone.
    pub fn color_only(&mut self, r: u8, g: u8, b: u8) -> &mut Self {
        self.0[0] = 0;
        self.0[1] = VF1_LED_COLOR;
        self.0[O_LED_R] = r;
        self.0[O_LED_G] = g;
        self.0[O_LED_B] = b;
        self
    }

    /// Resistance-style trigger effect: mode + param[0]=start, param[1]=force.
    pub fn trigger(
        &mut self,
        left: Option<(u8, u8, u8)>,
        right: Option<(u8, u8, u8)>,
    ) -> &mut Self {
        if let Some((mode, start, force)) = left {
            self.0[O_TRIGGER_L_MODE] = mode;
            self.0[O_TRIGGER_L_PARAM] = start;
            self.0[O_TRIGGER_L_PARAM + 1] = force;
            self.0[0] |= VF0_TRIGGER_L;
        }
        if let Some((mode, start, force)) = right {
            self.0[O_TRIGGER_R_MODE] = mode;
            self.0[O_TRIGGER_R_PARAM] = start;
            self.0[O_TRIGGER_R_PARAM + 1] = force;
            self.0[0] |= VF0_TRIGGER_R;
        }
        self
    }

    /// mdrv-ds volume unlock: without bit4 + these bytes the jack stays
    /// silent on PC-paired pads.
    pub fn volumes(&mut self, hp: u8, speaker: bool) -> &mut Self {
        self.0[0] |= VF0_HP_VOLUME | VF0_SPEAKER_VOLUME | VF0_MIC_VOLUME | VF0_AUDIO_CONTROL;
        self.0[1] |= VF1_AUDIO_CONTROL2;
        self.0[O_HP_VOLUME] = hp.min(0x7F);
        self.0[O_SPEAKER_VOLUME] = if speaker { 0x50 } else { 0x40 };
        self.0[O_MIC_VOLUME] = 0x20;
        self.0[O_AUDIO_CONTROL] = 0x00;
        self.0[O_AUDIO_CONTROL2] = if speaker { 5 } else { 0 };
        self
    }

    /// Audio-routing state for the sink. IMPORTANT: this mirrors the
    /// historically PROVEN `volumes()` shape — ALL volume-enable bits set,
    /// audio_control2 on, sane speaker byte. The vds one-sided table
    /// (clearing the inactive path's enable + audio2) leaves the
    /// headphone amp unconfigured on this firmware: route flips happened
    /// but the jack stayed silent. Routing actually happens via the path
    /// bits here PLUS the 0x36 speaker-block TLV tag; the Opus frame
    /// follows the tag, so both enables set causes no bleed. `vol` is
    /// the audible amp byte; haptics unaffected.
    pub fn audio_route(&mut self, vol: u8, jack: bool) -> &mut Self {
        let vol = vol.min(0x7F);
        self.0[0] |= VF0_HP_VOLUME | VF0_SPEAKER_VOLUME | VF0_MIC_VOLUME | VF0_AUDIO_CONTROL;
        self.0[1] |= VF1_AUDIO_CONTROL2;
        self.0[O_HP_VOLUME] = vol;
        self.0[O_SPEAKER_VOLUME] = vol;
        self.0[O_MIC_VOLUME] = 0x20;
        self.0[O_AUDIO_CONTROL] = if jack { 0x00 } else { 0x30 | 0x09 }; // path bits
        self.0[O_AUDIO_CONTROL2] = if jack { 0 } else { 5 };
        self
    }
}

// ---- Reports (BT dialect, mdrv-ds audio.rs parity) -----------------------

pub fn state_report_031(seq: u8, state: &[u8; 47]) -> Vec<u8> {
    let mut r = vec![0u8; REPORT_0X31];
    r[0] = 0x31;
    r[1] = seq << 4;
    r[2] = 0x10;
    r[3..50].copy_from_slice(state);
    put_crc(&mut r);
    r
}

pub fn state_report_002_usb(state: &[u8; 47]) -> Vec<u8> {
    let mut r = vec![0u8; REPORT_0X02_USB];
    r[0] = 0x02;
    r[1..48].copy_from_slice(state);
    r
}

/// 0x36 (398 B) combined: control TLV + 63 B state + 64 B haptics s8 +
/// 200 B Opus. State63 derives from the 47 B common state (pad accepts
/// the 63 B form; mdrv-ds embeds the full state63 ??? here we zero-extend
/// the common block, enough for the bench; the sink will build a real
/// state63).
pub fn audio_report_036(
    seq: u8,
    counter: u8,
    state: &StateBlock,
    hap: &[u8; 64],
    frame: &[u8],
    jack: bool,
) -> Vec<u8> {
    audio_report_036_flags(seq, counter, state, hap, frame, jack, 0xFF)
}

/// `ctrl` selects the control-TLV enable byte: 0xFF includes the mic
/// uplink (vdsd parity); 0xFE (the 0x35 ladder value) may suppress the
/// per-report echo frames that flood readers over BTHENUM.
pub fn audio_report_036_flags(
    seq: u8,
    counter: u8,
    state: &StateBlock,
    hap: &[u8; 64],
    frame: &[u8],
    jack: bool,
    ctrl: u8,
) -> Vec<u8> {
    let frame_len = frame.len().min(200);
    let mut r = vec![0u8; REPORT_0X36];
    r[0] = 0x36;
    r[1] = seq << 4;
    r[2] = 0x91;
    r[3] = 0x07;
    r[4] = ctrl;
    r[5] = 64;
    r[6] = 64;
    r[7] = 64;
    r[8] = 64;
    r[9] = 64;
    r[10] = counter;
    r[11] = 0x90;
    r[12] = 63;
    // 63 B state slot; the 47 B common block is zero-extended (the real
    // state63 builder lands with the sink).
    r[13..13 + 47].copy_from_slice(&state.0);
    r[76] = 0x92;
    r[77] = 64;
    r[78..142].copy_from_slice(hap);
    r[142] = if jack { 0x96 } else { 0x93 };
    r[143] = frame_len as u8;
    r[144..144 + frame_len].copy_from_slice(&frame[..frame_len]);
    put_crc(&mut r);
    r
}

pub fn audio_report_035(seq: u8, counter: u8, frame: &[u8; OPUS_BYTES], jack: bool) -> Vec<u8> {
    let mut r = vec![0u8; REPORT_0X35];
    r[0] = 0x35;
    r[1] = seq << 4;
    r[2] = 0x91;
    r[3] = 0x07;
    r[4] = 0xFE;
    r[9] = counter;
    r[11] = if jack { 0x96 } else { 0x93 };
    r[12] = 0xC8;
    r[13..213].copy_from_slice(frame);
    put_crc(&mut r);
    r
}

/// Session-open INIT: 0x32 (142 B) with FIXED seq 0x10 and a 63 B state
/// TLV (0x90/63). mdrv-ds/vdsd proven on every session open.
pub fn init_report_032(state63: &[u8; 63]) -> Vec<u8> {
    let mut r = vec![0u8; 142];
    r[0] = 0x32;
    r[1] = 0x10; // FIXED sequence (own family - never shared with 0x31/0x36)
    r[2] = 0x90; // 0x10 | sized - state sub-packet
    r[3] = 63;
    r[4..67].copy_from_slice(state63);
    put_crc(&mut r);
    r
}

/// Mic report 0x32 (142 B), own sequence family: opens/closes the pad mic.
/// `mic_seq` echoes at [4] and [10]; increment after each send.
pub fn mic_report_032(mic_seq: u8, active: bool) -> Vec<u8> {
    let mut r = vec![0u8; 142];
    r[0] = 0x32;
    r[1] = mic_seq << 4;
    r[2] = 0x91;
    r[3] = 0x07;
    r[4] = if active { 0xFF } else { 0xFE };
    r[5] = 64;
    r[6] = 64;
    r[7] = 64;
    r[8] = 64;
    r[9] = 64;
    r[10] = mic_seq;
    r[11] = 0x92;
    r[12] = 0x40;
    put_crc(&mut r);
    r
}

// ---- Pad writer ----------------------------------------------------------

pub struct PadWriter {
    file: File,
    pub transport: Transport,
    /// Exact report sizes are written (78/334/398/542 B). Zero-padding to
    /// the collection's 547 B max transmits oversized reports over the BT
    /// interrupt channel and desyncs the pad's HID parser (ghost input
    /// frames until power-cycle). write() is used instead of write_all()
    /// because hidclass reports the padded byte count for BT collections.
    out_len: usize,
    seq: u8,
}

impl PadWriter {
    pub fn open(path: &str, out_len: usize) -> std::io::Result<PadWriter> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(Path::new(path))?;
        Ok(PadWriter {
            transport: Transport::from_path(path),
            // Exact collection length: DS4 USB reports are 32 bytes and
            // must not be padded to 48. Fall back to 48 only when the
            // caps report nothing.
            out_len: if out_len == 0 { 48 } else { out_len },
            file,
            seq: 0,
        })
    }

    /// Sends a HID feature report (HidD_SetFeature) on the same handle.
    pub fn set_feature(&mut self, report: &[u8]) -> std::io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        let ok = unsafe {
            crate::ffi::HidD_SetFeature(
                self.file.as_raw_handle() as isize,
                report.as_ptr() as *mut std::ffi::c_void,
                report.len() as u32,
            )
        };
        if ok != 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    pub fn report_len(&self) -> usize {
        self.out_len
    }

    fn write_exact(&mut self, report: &[u8]) -> std::io::Result<()> {
        let n = self.file.write(report)?;
        // hidclass may report more than we asked for on BT collections;
        // what matters is the call succeeded and the report went out at
        // its exact declared size.
        let _ = n;
        self.file.flush()
    }

    pub fn write_state(&mut self, state: &StateBlock) -> std::io::Result<()> {
        let report = match self.transport {
            Transport::Usb => state_report_002_usb(&state.0),
            Transport::Bt => state_report_031(self.seq, &state.0),
        };
        self.write_exact(&report)?;
        self.seq = (self.seq + 1) & 0x0F;
        Ok(())
    }

    pub fn write_raw(&mut self, report: &[u8]) -> std::io::Result<()> {
        self.write_exact(report)
    }

    /// Recovery burst: valid, CRC-carrying zero-state 0x31 reports to walk
    /// the pad out of a stuck audio/0x36 session back to plain-report mode.
    pub fn recover(&mut self, count: usize) -> std::io::Result<()> {
        let st = StateBlock::new();
        for _ in 0..count {
            self.write_state(&st)?;
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    pub fn seq(&mut self) -> u8 {
        let s = self.seq;
        self.seq = (self.seq + 1) & 0x0F;
        s
    }
}

// ---- 0x36 streaming bench (M2) -------------------------------------------

pub struct BenchStats {
    pub writes: u64,
    pub errors: u64,
    pub write_us_min: u128,
    pub write_us_avg: u128,
    pub write_us_p95: u128,
    pub write_us_max: u128,
    pub late_frames: u64,
}

/// Stream `seconds` of 0x36-shaped reports at the 10.667 ms cadence with
/// a zero Opus payload (throughput/jitter bench; audio content is silence
/// padding ??? real Opus comes with the sink). Returns write-latency stats.
pub fn bench_036(writer: &mut PadWriter, seconds: u64, jack: bool) -> std::io::Result<BenchStats> {
    let state = StateBlock::new();
    let hap = [0u8; 64];
    let frame = [0u8; OPUS_BYTES];
    let mut latencies: Vec<u128> = Vec::new();
    let mut errors = 0u64;
    let mut late = 0u64;
    let frames = (seconds as u128 * 93) as u64; // 1000/10.667 ??? 93.75 Hz
    let mut counter: u8 = 0xFF;
    let mut next = Instant::now();
    for i in 0..frames {
        let report = audio_report_036(writer.seq(), counter, &state, &hap, &frame, jack);
        let t0 = Instant::now();
        if writer.write_raw(&report).is_err() {
            errors += 1;
        }
        let dt = t0.elapsed().as_micros();
        latencies.push(dt);
        counter = counter.wrapping_add(1);
        next += SEND_INTERVAL;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            late += 1;
            next = now;
        }
        let _ = i;
    }
    latencies.sort_unstable();
    let n = latencies.len().max(1) as u128;
    let p95 = latencies[(latencies.len().saturating_sub(1) * 95) / 100];
    Ok(BenchStats {
        writes: latencies.len() as u64,
        errors,
        write_us_min: latencies.first().copied().unwrap_or(0),
        write_us_avg: latencies.iter().sum::<u128>() / n,
        write_us_p95: p95,
        write_us_max: latencies.last().copied().unwrap_or(0),
        late_frames: late,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_known_vector() {
        // crc32_seed(s, data) == zlib CRC-32 of the byte string s||data.
        // Well-known vectors: CRC32(0x00) = 0xD202EF8D, CRC32("a") = 0xE8B7BE43.
        assert_eq!(crc32_seed(0x00, b""), 0xD202_EF8D);
        assert_eq!(crc32_seed(b'a', b""), 0xE8B7_BE43);
    }

    #[test]
    fn crc_seed_changes_result() {
        let a = crc32_seed(0xA2, b"payload");
        let b = crc32_seed(0xA1, b"payload");
        assert_ne!(a, b);
    }

    #[test]
    fn state_report_shape() {
        let st = StateBlock::new();
        let r = state_report_031(3, &st.0);
        assert_eq!(r.len(), REPORT_0X31);
        assert_eq!(r[0], 0x31);
        assert_eq!(r[1], 0x30);
        assert_eq!(r[2], 0x10);
        let tail = r[REPORT_0X31 - 4..].to_vec();
        assert_eq!(
            tail,
            crc32_seed(0xA2, &r[..REPORT_0X31 - 4])
                .to_le_bytes()
                .to_vec()
        );
    }

    #[test]
    fn usb_state_report_shape() {
        let st = StateBlock::new();
        let r = state_report_002_usb(&st.0);
        assert_eq!(r.len(), REPORT_0X02_USB);
        assert_eq!(r[0], 0x02);
    }

    #[test]
    fn report_036_layout() {
        let state = StateBlock::new();
        let r = audio_report_036(1, 0xFF, &state, &[0u8; 64], &[7u8; OPUS_BYTES], false);
        assert_eq!(r.len(), REPORT_0X36);
        assert_eq!(r[0], 0x36);
        assert_eq!(r[10], 0xFF);
        assert_eq!(r[11], 0x90);
        assert_eq!(r[76], 0x92);
        assert_eq!(r[142], 0x93);
        assert_eq!(r[143], 200);
        assert_eq!(r[144 + 100], 7);
        assert_eq!(
            r[REPORT_0X36 - 4..].to_vec(),
            crc32_seed(0xA2, &r[..REPORT_0X36 - 4])
                .to_le_bytes()
                .to_vec()
        );
    }

    #[test]
    fn transport_detection() {
        assert_eq!(
            Transport::from_path(r"\\?\hid#vid_054c&pid_0ce6&mi_03#8&1#{g}"),
            Transport::Usb
        );
        assert_eq!(
            Transport::from_path(
                r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&0ce6#9&1#{g}"
            ),
            Transport::Bt
        );
    }

    #[test]
    fn bthenum_path_matches() {
        assert!(crate::pad::path_matches_dualsense(
            r"\\?\HID#{00001124-0000-1000-8000-00805F9B34FB}_VID&0002054C_PID&0CE6#9&35BECC5A&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}"
        ));
        assert!(!crate::pad::path_matches_dualsense(
            r"\\?\hid#vid_0461&pid_4002&mi_00#8&2#{g}"
        ));
    }

    #[test]
    fn flags_and_offsets() {
        let mut st = StateBlock::new();
        st.rumble(10, 20).lightbar(1, 2, 3).player_leds(0x1F);
        assert_eq!(st.0[0] & VF0_RUMBLE_R, VF0_RUMBLE_R);
        assert_eq!(st.0[0] & VF0_RUMBLE_L, VF0_RUMBLE_L);
        assert_eq!(st.0[O_RUMBLE_L], 10);
        assert_eq!(st.0[O_RUMBLE_R], 20);
        assert_eq!(st.0[1] & VF1_LED_COLOR, VF1_LED_COLOR);
        assert_eq!((st.0[O_LED_R], st.0[O_LED_G], st.0[O_LED_B]), (1, 2, 3));
        assert_eq!(st.0[1] & VF1_PLAYER_LEDS, VF1_PLAYER_LEDS);
    }

    #[test]
    fn led_brightness_and_pattern_bits() {
        let mut st = StateBlock::new();
        st.led_brightness(2);
        assert_eq!(st.0[O_LED_BRIGHTNESS], 2);
        assert_eq!(st.0[O_VALID_FLAG2] & VF2_LED_BRIGHTNESS, VF2_LED_BRIGHTNESS);
        st.led_brightness(9);
        assert_eq!(st.0[O_LED_BRIGHTNESS], 2, "brightness clamps to 2");
        st.led_brightness(0);
        assert_eq!(st.0[O_LED_BRIGHTNESS], 0);
        for slot in 1..=5usize {
            assert_eq!(
                PLAYER_LED_PATTERN_BITS[slot],
                PLAYER_LED_PATTERNS[slot - 1],
                "override {slot} is the slot {slot} pattern"
            );
        }
        assert_eq!(player_led_pattern_bits(0), 0x00);
        assert_eq!(player_led_pattern_bits(6), 0x11);
        assert_eq!(player_led_pattern_bits(7), 0x0E);
        assert_eq!(player_led_pattern_bits(9), 0x0E, "override clamps to 7");
    }

    /// The DS4 output common block (kernel
    /// `dualshock4_output_report_common`): flags, flags, reserved,
    /// motor_right, motor_left, r, g, b, blink_on, blink_off. USB puts
    /// the block at 1, BT at 3 — after 0x11 and the 0xC0 hw-control
    /// byte. Missing the reserved byte put colors on the motors.
    #[test]
    fn ds4_report_common_block_sits_after_the_reserved_byte() {
        let r = ds4_report(Transport::Usb, 32, 0x11, 0x22, (1, 2, 3), Some((4, 5)));
        assert_eq!(r[0], 0x05);
        assert_eq!(r[1], 0x07); // rumble + LED + blink
        assert_eq!(r[4], 0x11); // motor right
        assert_eq!(r[5], 0x22); // motor left
        assert_eq!((r[6], r[7], r[8]), (1, 2, 3));
        assert_eq!((r[9], r[10]), (4, 5));
        assert_eq!(r.len(), 32);

        let b = ds4_report(Transport::Bt, 0, 0x11, 0x22, (1, 2, 3), None);
        assert_eq!(b[0], 0x11);
        assert_eq!(b[1], 0xC0); // HID | CRC32 hw control
        assert_eq!(b[3], 0x03);
        assert_eq!(b[6], 0x11);
        assert_eq!(b[7], 0x22);
        assert_eq!((b[8], b[9], b[10]), (1, 2, 3));
        assert_eq!(b.len(), DS4_REPORT_0X11);
    }

    #[test]
    fn identity_carries_the_bt_mac() {
        assert_eq!(mac_from_identity("a453854cdafd"), Some(0xA453_854C_DAFD));
        assert_eq!(mac_from_identity("2017.01"), None);
        assert_eq!(mac_from_identity(""), None);
    }
}
