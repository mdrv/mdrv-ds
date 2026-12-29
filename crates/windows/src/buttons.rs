//! DualSense button maps for the two report shapes we care about,
//! shared by the daemon (parse/act) and the shim (mask/swallow).
//! DualShock 4 arms: USB (`Shape::Ds4Usb`) and Bluetooth
//! (`Shape::Ds4Bt`). The DS4 shares the DualSense's 64 B 0x01 USB
//! envelope but has different offsets, so only the pad model — decided
//! from the device path, never from the bytes — can pick the parse
//! (`shape_for`); over BT the model picks 0x11 and the frame's CRC-32
//! is the authority.
//!
//! USB layout (ReadFile buffer includes the 0x01 report id) verified
//! against dualshock-tools' DS5_BUTTON_MAP (their bytes are id-less, +1):
//!   [5] L2 analog, [6] R2 analog
//!   [8] hat (low nibble) + face (high nibble: square 0x10 cross 0x20
//!       circle 0x40 triangle 0x80)
//!   [9] L1 0x01 R1 0x02 create 0x10 options 0x20 L3 0x40 R3 0x80
//!   [10] PS 0x01 touchpad 0x02 mute 0x04
//!   [16] IMU, [33] touchpad packets
//! BT layout (78 B 0x31, 0xA1 stripped) per kernel/wiki, +1 vs USB from
//! byte 8 onward; marked experimental — verify with `buttons --bt`.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Btn {
    Square,
    Cross,
    Circle,
    Triangle,
    Create,
    Options,
    L3,
    R3,
    L1,
    R1,
    L2,
    R2,
    Ps,
    Touchpad,
}

impl Btn {
    /// Canonical button order: the state dump's listing order and the
    /// bit positions `chords::pressed_bits` reports (legend bit i = ALL[i]).
    pub const ALL: [Btn; 14] = [
        Btn::Square,
        Btn::Cross,
        Btn::Circle,
        Btn::Triangle,
        Btn::Create,
        Btn::Options,
        Btn::L1,
        Btn::R1,
        Btn::L2,
        Btn::R2,
        Btn::L3,
        Btn::R3,
        Btn::Ps,
        Btn::Touchpad,
    ];

    pub fn parse(name: &str) -> Option<Btn> {
        Some(match name.to_ascii_lowercase().as_str() {
            "south" | "cross" | "x" => Btn::Cross,
            "east" | "circle" | "o" => Btn::Circle,
            "west" | "square" | "s" => Btn::Square,
            "north" | "triangle" | "t" => Btn::Triangle,
            "share" | "create" => Btn::Create,
            "options" | "start" | "menu" => Btn::Options,
            "l3" => Btn::L3,
            "r3" => Btn::R3,
            "l1" => Btn::L1,
            "r1" => Btn::R1,
            "l2" => Btn::L2,
            "r2" => Btn::R2,
            "ps" => Btn::Ps,
            "touchpad" | "tp" => Btn::Touchpad,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Btn::Square => "square",
            Btn::Cross => "cross",
            Btn::Circle => "circle",
            Btn::Triangle => "triangle",
            Btn::Create => "create",
            Btn::Options => "options",
            Btn::L3 => "L3",
            Btn::R3 => "R3",
            Btn::L1 => "L1",
            Btn::R1 => "R1",
            Btn::L2 => "L2",
            Btn::R2 => "R2",
            Btn::Ps => "PS",
            Btn::Touchpad => "touchpad",
        }
    }

    /// (byte offset, mask) in a USB 64 B 0x01 ReadFile buffer.
    fn usb_loc(self) -> (usize, u8) {
        match self {
            Btn::Square => (8, 0x10),
            Btn::Cross => (8, 0x20),
            Btn::Circle => (8, 0x40),
            Btn::Triangle => (8, 0x80),
            Btn::Create => (9, 0x10),
            Btn::Options => (9, 0x20),
            Btn::L3 => (9, 0x40),
            Btn::R3 => (9, 0x80),
            Btn::L1 => (9, 0x01),
            Btn::R1 => (9, 0x02),
            Btn::L2 => (9, 0x04),
            Btn::R2 => (9, 0x08),
            Btn::Ps => (10, 0x01),
            Btn::Touchpad => (10, 0x02),
        }
    }

    /// (byte offset, mask) in a BT 78 B 0x31 buffer. Experimental.
    fn bt_loc(self) -> (usize, u8) {
        match self {
            Btn::Square => (9, 0x10),
            Btn::Cross => (9, 0x20),
            Btn::Circle => (9, 0x40),
            Btn::Triangle => (9, 0x80),
            Btn::Create => (10, 0x10),
            Btn::Options => (10, 0x20),
            Btn::L3 => (10, 0x40),
            Btn::R3 => (10, 0x80),
            Btn::L1 => (10, 0x01),
            Btn::R1 => (10, 0x02),
            Btn::L2 => (10, 0x04),
            Btn::R2 => (10, 0x08),
            Btn::Ps => (11, 0x01),
            Btn::Touchpad => (11, 0x02),
        }
    }

    /// (byte offset, mask) in a DS4 input buffer (kernel hid-playstation
    /// `dualshock4_input_report_common`): face byte (hat low nibble,
    /// square 0x10 cross 0x20 circle 0x40 triangle 0x80), then L1 0x01
    /// R1 0x02 L2 0x04 R2 0x08 share 0x10 options 0x20 L3 0x40 R3 0x80,
    /// then PS 0x01 touchpad 0x02. USB puts that block at 5; BT (0x11)
    /// carries it two bytes later, at 7.
    fn ds4_loc(self, shape: Shape) -> (usize, u8) {
        let shift = if shape == Shape::Ds4Bt { 2 } else { 0 };
        match self {
            Btn::Square => (5 + shift, 0x10),
            Btn::Cross => (5 + shift, 0x20),
            Btn::Circle => (5 + shift, 0x40),
            Btn::Triangle => (5 + shift, 0x80),
            Btn::Create => (6 + shift, 0x10),
            Btn::Options => (6 + shift, 0x20),
            Btn::L3 => (6 + shift, 0x40),
            Btn::R3 => (6 + shift, 0x80),
            Btn::L1 => (6 + shift, 0x01),
            Btn::R1 => (6 + shift, 0x02),
            Btn::L2 => (6 + shift, 0x04),
            Btn::R2 => (6 + shift, 0x08),
            Btn::Ps => (7 + shift, 0x01),
            Btn::Touchpad => (7 + shift, 0x02),
        }
    }
}

/// Report shape of an input frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// DualSense USB, 64 B, report id 0x01.
    Usb,
    /// DualSense Bluetooth, 78 B, report id 0x31.
    Bt,
    /// DualShock 4 USB, 64 B, report id 0x01 — same envelope as the
    /// DualSense's, different offsets. Only the pad model (from the
    /// device path) can tell the two apart.
    Ds4Usb,
    /// DualShock 4 Bluetooth, 78 B, report id 0x11 with a CRC-32 tail.
    /// `shape_for` only returns it for CRC-valid frames.
    Ds4Bt,
}

/// DualSense shapes only. A 64 B 0x01 frame is ambiguous — the DS4 USB
/// envelope collides — so model-aware callers use `shape_for`.
pub fn shape_of(buf: &[u8]) -> Option<Shape> {
    match (buf.len(), buf[0]) {
        (64, 0x01) => Some(Shape::Usb),
        (78, 0x31) => Some(Shape::Bt),
        _ => None,
    }
}

/// Parse shape for a pad model. The model comes from
/// `pad::model_from_path` at enumeration, never from the bytes: this is
/// the only disambiguation there is for the colliding USB envelopes.
pub fn shape_for(model: crate::pad::PadModel, buf: &[u8]) -> Option<Shape> {
    match (model, buf.len(), buf.first()) {
        (crate::pad::PadModel::DualSense, 64, Some(0x01)) => Some(Shape::Usb),
        (crate::pad::PadModel::DualSense, 78, Some(0x31)) => Some(Shape::Bt),
        // USB 64 B frames — and the MINIMAL BT report (0x01, 10 B:
        // report id + the first 9 common bytes) that DS4-compatible
        // third-party pads send instead of the full 0x11 (kernel
        // hid-playstation: "Some third-party pads never switch to the
        // full 0x11 report"). Its head is byte-identical to the USB
        // frame, so the Ds4Usb parse applies; hidclass padding makes
        // any length >= 10 legal. This frame carries no battery byte.
        (crate::pad::PadModel::DualShock4, l, Some(0x01)) if l >= 10 => Some(Shape::Ds4Usb),
        (crate::pad::PadModel::DualShock4, l, Some(0x11)) if l >= 78 => {
            // DS4 BT frames carry a CRC-32 (HIDP seed 0xA1) over the
            // first 74 bytes; BTHENUM strips the 0xA1 transport byte,
            // so the seed is added here. A bad CRC drops the frame, so
            // feature replies and corrupted reads never masquerade as
            // input (DS4Windows policy, minus the disconnect counter).
            // hidclass pads reads up to the collection's
            // InputReportByteLength (547 over BTHENUM), so accept any
            // buffer at report length and validate the real 74-byte
            // payload — an exact-length gate would drop every frame.
            let crc = u32::from_le_bytes([buf[74], buf[75], buf[76], buf[77]]);
            if crate::bt::crc32_seed(0xA1, &buf[..74]) == crc {
                Some(Shape::Ds4Bt)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// True when the frame is a genuine control/input report. BT pads
/// interleave ack/uplink/sync frames on the interrupt channel; BTHENUM
/// surfaces those to readers as if they were input reports — FF16 parses
/// them as phantom buttons (mdrv-ds filters the same class on Linux:
/// "[1]&0x0F != 0x01 → drop non-control frames").
pub fn is_input_frame(buf: &[u8], shape: Shape) -> bool {
    match shape {
        // Ds4Bt frames were CRC-checked in `shape_for` already.
        Shape::Usb | Shape::Ds4Usb | Shape::Ds4Bt => true,
        Shape::Bt => buf.get(1).is_some_and(|v| v & 0x0F == 0x01),
    }
}

/// Charge state reported alongside the battery level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Charge {
    Discharging,
    Charging,
    Full,
    NotCharging,
    Unknown,
}

impl Charge {
    pub fn as_str(self) -> &'static str {
        match self {
            Charge::Discharging => "discharging",
            Charge::Charging => "charging",
            Charge::Full => "full",
            Charge::NotCharging => "not-charging",
            Charge::Unknown => "unknown",
        }
    }
}

/// Battery level and charge state from a status nibble pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    /// 0-100, rounded to the middle of the reported 10 % bucket
    pub percent: u8,
    pub charge: Charge,
}

/// Byte index of the battery/status block: id-less 52 in the kernel's
/// `dualsense_input_report` (`status[0]`), which is 53 with the USB
/// report id and 54 in the BT buffer (+1 shift from byte 8). DS4: the
/// 32-byte common block puts `status[0]` at 29 — 30 absolute over USB,
/// 32 over BT. One byte past is `reserved3` (always zero): reading it
/// made every DS4 report a constant 5 %.
fn status_offset(shape: Shape) -> usize {
    match shape {
        Shape::Usb => 53,
        Shape::Bt => 54,
        Shape::Ds4Usb => 30,
        Shape::Ds4Bt => 32,
    }
}

/// Decodes the battery/status byte. DualSense: low nibble is the level
/// in 10 % buckets, high nibble the charge state (kernel
/// hid-playstation). DS4: level in the low nibble, cable in bit 4, 11
/// = full, 14/15 = error states — pending a live-dump check (plan
/// Phase 1 exit).
pub fn battery(buf: &[u8], shape: Shape) -> Option<Battery> {
    let v = *buf.get(status_offset(shape))?;
    if matches!(shape, Shape::Ds4Usb | Shape::Ds4Bt) {
        let level = v & 0x0F;
        let plugged = v & 0x10 != 0;
        let (percent, charge) = match level {
            11 => (100, Charge::Full),
            14 | 15 => (0, Charge::NotCharging),
            l if l <= 10 => (
                (l * 10 + 5).min(100),
                if plugged {
                    Charge::Charging
                } else {
                    Charge::Discharging
                },
            ),
            _ => (0, Charge::Unknown),
        };
        return Some(Battery { percent, charge });
    }
    let level = v & 0x0F;
    let (percent, charge) = match v >> 4 {
        0x0 => ((level.min(10) * 10 + 5).min(100), Charge::Discharging),
        0x1 => ((level.min(10) * 10 + 5).min(100), Charge::Charging),
        0x2 => (100, Charge::Full),
        // Voltage/temperature out of range, temperature error.
        0xA | 0xB => (0, Charge::NotCharging),
        _ => (0, Charge::Unknown),
    };
    Some(Battery { percent, charge })
}

/// Overwrite a report with a fully neutral state (used to defuse
/// non-input frames in-place for consumers we cannot drop reads for).
pub fn neutralize(buf: &mut [u8], shape: Shape) {
    let (stick_off, btn_start, btn_end, hat, trig_l, trig_r) = match shape {
        Shape::Usb => (1, 8, 11, 8, 5, 6),
        Shape::Bt => (2, 9, 12, 9, 6, 7),
        Shape::Ds4Usb => (1, 5, 8, 5, 8, 9),
        Shape::Ds4Bt => (3, 7, 10, 7, 10, 11),
    };
    if let Some(s) = buf.get_mut(stick_off..stick_off + 4) {
        s.fill(128);
    }
    if buf.len() >= btn_end {
        buf[btn_start..btn_end].fill(0);
    }
    if let Some(h) = buf.get_mut(hat) {
        *h = (*h & 0xF0) | 0x08; // hat neutral
    }
    if let Some(t) = buf.get_mut(trig_l) {
        *t = 0;
    }
    if let Some(t) = buf.get_mut(trig_r) {
        *t = 0;
    }
}

pub fn down(buf: &[u8], shape: Shape, b: Btn) -> bool {
    // Analog triggers count as "down" past ~25% press, with the same
    // hysteresis the Linux proxy uses (press 0x40 / release 0x30).
    if matches!(b, Btn::L2 | Btn::R2) {
        return trigger(buf, shape, b) > 0x40;
    }
    let (off, mask) = match shape {
        Shape::Usb => b.usb_loc(),
        Shape::Bt => b.bt_loc(),
        Shape::Ds4Usb | Shape::Ds4Bt => b.ds4_loc(shape),
    };
    buf.get(off).is_some_and(|v| v & mask != 0)
}

/// Analog trigger value with per-shape offset (BT layout per the Linux
/// proxy's layout_for: trig0 = 6 -> L2@6, R2@7; USB trig0 = 5).
pub fn trigger(buf: &[u8], shape: Shape, b: Btn) -> u8 {
    let off = match (shape, b) {
        (Shape::Usb, Btn::L2) => 5,
        (Shape::Usb, Btn::R2) => 6,
        (Shape::Bt, Btn::L2) => 6,
        (Shape::Bt, Btn::R2) => 7,
        (Shape::Ds4Usb, Btn::L2) => 8,
        (Shape::Ds4Usb, Btn::R2) => 9,
        (Shape::Ds4Bt, Btn::L2) => 10,
        (Shape::Ds4Bt, Btn::R2) => 11,
        _ => return 0,
    };
    buf.get(off).copied().unwrap_or(0)
}

/// D-pad hat nibble (0 N, 1 NE, 2 E, 3 SE, 4 S, 5 SW, 6 W, 7 NW,
/// 8 = neutral, 9-0xF = junk/neutral). `nav` matches cardinals exactly.
pub fn hat(buf: &[u8], shape: Shape) -> u8 {
    let off = match shape {
        Shape::Usb => 8,
        Shape::Bt => 9,
        Shape::Ds4Usb => 5,
        Shape::Ds4Bt => 7,
    };
    match buf.get(off) {
        Some(v) if *v & 0x0F < 8 => *v & 0x0F,
        _ => 8,
    }
}

/// mdrv-ds `buttons_live()`: no button held AND both triggers below the
/// release threshold.
pub fn buttons_live(buf: &[u8], shape: Shape) -> bool {
    let (start, end) = match shape {
        Shape::Usb => (8, 11),
        Shape::Bt => (9, 12),
        Shape::Ds4Usb => (5, 8),
        Shape::Ds4Bt => (7, 10),
    };
    if buf[start..end].iter().any(|v| *v != 0) {
        return false;
    }
    trigger(buf, shape, Btn::L2) <= 0x30 && trigger(buf, shape, Btn::R2) <= 0x30
}

/// Clear the bits of `buttons` in the report (swallow from the consumer).
pub fn mask(buf: &mut [u8], shape: Shape, buttons: &[Btn]) {
    for b in buttons {
        let (off, m) = match shape {
            Shape::Usb => b.usb_loc(),
            Shape::Bt => b.bt_loc(),
            Shape::Ds4Usb | Shape::Ds4Bt => b.ds4_loc(shape),
        };
        if let Some(v) = buf.get_mut(off) {
            *v &= !m;
        }
    }
}

/// Human-readable button state line (daemon/CLI live dump).
pub fn dump(buf: &[u8], shape: Shape) -> String {
    let held: Vec<&str> = Btn::ALL
        .iter()
        .copied()
        .filter(|b| down(buf, shape, *b))
        .map(|b| b.name())
        .collect();
    let hat = match shape {
        Shape::Usb => 8,
        Shape::Bt => 9,
        Shape::Ds4Usb => 5,
        Shape::Ds4Bt => 7,
    };
    let nib = buf.get(hat).map(|v| v & 0x0F).unwrap_or(8);
    let dir = match nib {
        0 => " N",
        1 => "NE",
        2 => " E",
        3 => "SE",
        4 => " S",
        5 => "SW",
        6 => " W",
        7 => "NW",
        _ => " -",
    };
    let stick_off = match shape {
        Shape::Usb => 1,
        Shape::Bt => 2,
        Shape::Ds4Usb => 1,
        Shape::Ds4Bt => 3,
    };
    // Symmetric scale (0 -> -1.00, 255 -> +1.00); see monitor's note.
    let norm = |v: u8| (v as f64 - 127.5) / 127.5;
    let (lx, ly, rx, ry) = (
        buf.get(stick_off).copied().unwrap_or(128),
        buf.get(stick_off + 1).copied().unwrap_or(128),
        buf.get(stick_off + 2).copied().unwrap_or(128),
        buf.get(stick_off + 3).copied().unwrap_or(128),
    );
    format!(
        "{}{} L2={:3} R2={:3} L=({:+.2},{:+.2}) R=({:+.2},{:+.2})",
        if held.is_empty() {
            String::from("-")
        } else {
            held.join("+")
        },
        dir,
        trigger(buf, shape, Btn::L2),
        trigger(buf, shape, Btn::R2),
        norm(lx),
        norm(ly),
        norm(rx),
        norm(ry)
    )
}

/// Touchpad finger 0: (touching, x, y) in pad units (DualSense x
/// 0..1919 y 0..1079; DS4 y 0..941 — `touch_extents`).
pub fn touch0(buf: &[u8], shape: Shape) -> Option<(bool, u16, u16)> {
    let p: &[u8] = match shape {
        // DualSense: BT common block sits one byte later than USB (no
        // report-id prefix shift relative to USB here: touch is USB
        // [33], BT [34]).
        Shape::Usb | Shape::Bt => {
            let off = if shape == Shape::Usb { 33 } else { 34 };
            buf.get(off..off + 4)?
        }
        // DS4: a packet count at [33] (USB) / [35] (BT), then 9 B
        // packets (timestamp + two 4 B fingers) after it. Packets
        // arrive oldest-first, so the LAST one carries the freshest
        // finger state (kernel / ebiten read the last slot); BT
        // carries 4 packets, USB 3.
        Shape::Ds4Usb | Shape::Ds4Bt => {
            let (count_off, max) = if shape == Shape::Ds4Bt {
                (35, 4)
            } else {
                (33, 3)
            };
            let count = (*buf.get(count_off)? as usize).min(max);
            if count == 0 {
                return Some((false, 0, 0));
            }
            let first = if shape == Shape::Ds4Bt { 36 } else { 34 };
            let base = first + 9 * (count - 1);
            buf.get(base + 1..base + 5)?
        }
    };
    let touching = p[0] & 0x80 == 0;
    let x = p[1] as u16 | (((p[2] & 0x0F) as u16) << 8);
    let y = ((p[2] >> 4) as u16) | ((p[3] as u16) << 4);
    Some((touching, x, y))
}

/// Pad-native touch extents (`mouse::map_touch` normalizes against
/// these). DS4 extents per the kernel's DS4_TOUCHPAD_HEIGHT; the max y
/// gets re-checked against the live dump (plan Phase 1 exit).
pub fn touch_extents(shape: Shape) -> (u16, u16) {
    match shape {
        Shape::Ds4Usb | Shape::Ds4Bt => (1920, 942),
        _ => (1920, 1080),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usb() -> Vec<u8> {
        let mut v = vec![0u8; 64];
        v[0] = 0x01;
        v
    }

    #[test]
    fn usb_button_bits() {
        let mut buf = usb();
        buf[8] = 0x20; // cross
        buf[9] = 0x80; // R3
        buf[10] = 0x01; // PS
        assert!(down(&buf, Shape::Usb, Btn::Cross));
        assert!(down(&buf, Shape::Usb, Btn::R3));
        assert!(down(&buf, Shape::Usb, Btn::Ps));
        assert!(!down(&buf, Shape::Usb, Btn::Square));
        assert!(!down(&buf, Shape::Usb, Btn::L1));
    }

    #[test]
    fn analog_trigger_threshold() {
        let mut buf = usb();
        buf[5] = 0x50; // L2 ~31%
        assert!(down(&buf, Shape::Usb, Btn::L2));
        buf[5] = 0x20;
        assert!(!down(&buf, Shape::Usb, Btn::L2));
    }

    #[test]
    fn masking_clears_only_requested() {
        let mut buf = usb();
        buf[8] = 0x30; // cross + square
        buf[9] = 0x80;
        mask(&mut buf, Shape::Usb, &[Btn::Cross]);
        assert_eq!(buf[8], 0x10);
        assert_eq!(buf[9], 0x80);
    }

    #[test]
    fn touch_decode() {
        let mut buf = usb();
        buf[33] = 0x01;
        buf[34] = 0x80; // x low = 0x080
        buf[35] = 0x55; // x hi nibble 5 -> x = 0x580 = 1408; y low nibble 5
        buf[36] = 0x22; // y = 0x225 = 549
        let (t, x, y) = touch0(&buf, Shape::Usb).unwrap();
        assert!(t);
        assert_eq!((x, y), (1408, 549));
        buf[33] = 0x80;
        assert!(!touch0(&buf, Shape::Usb).unwrap().0);
    }

    #[test]
    fn bt_input_frame_filter() {
        let mut buf = vec![0u8; 78];
        buf[0] = 0x31;
        buf[1] = 0x21; // seq 2, payload type 1 = control/input
        assert!(is_input_frame(&buf, Shape::Bt));
        buf[1] = 0x20; // payload type 0 = inter frame
        assert!(!is_input_frame(&buf, Shape::Bt));
        buf[1] = 0x2A; // payload type A
        assert!(!is_input_frame(&buf, Shape::Bt));
        let usb = vec![0x01u8; 64];
        assert!(is_input_frame(&usb, Shape::Usb));
    }

    #[test]
    fn battery_levels_and_states() {
        let mut usb = usb();
        usb[53] = 0x07; // discharging, 70-79 %
        assert_eq!(
            battery(&usb, Shape::Usb).unwrap(),
            Battery {
                percent: 75,
                charge: Charge::Discharging
            }
        );
        usb[53] = 0x13; // charging, 30-39 %
        assert_eq!(battery(&usb, Shape::Usb).unwrap().charge, Charge::Charging);
        usb[53] = 0x2F;
        assert_eq!(
            battery(&usb, Shape::Usb).unwrap(),
            Battery {
                percent: 100,
                charge: Charge::Full
            }
        );
        usb[53] = 0xAC; // voltage/temperature out of range
        assert_eq!(
            battery(&usb, Shape::Usb).unwrap().charge,
            Charge::NotCharging
        );
        usb[53] = 0xF2; // charging error
        assert_eq!(battery(&usb, Shape::Usb).unwrap().charge, Charge::Unknown);

        // BT is the same block shifted one byte up.
        let mut bt = vec![0u8; 78];
        bt[0] = 0x31;
        bt[1] = 0x21;
        bt[54] = 0x05;
        assert_eq!(battery(&bt, Shape::Bt).unwrap().percent, 55);
        // Short buffers do not panic, they just report nothing.
        assert!(battery(&bt[..40], Shape::Bt).is_none());
    }

    fn ds4() -> Vec<u8> {
        let mut v = vec![0u8; 64];
        v[0] = 0x01;
        v
    }

    fn ds4bt() -> Vec<u8> {
        let mut v = vec![0u8; 78];
        v[0] = 0x11;
        v[1] = 0x80;
        let crc = crate::bt::crc32_seed(0xA1, &v[..74]);
        v[74..78].copy_from_slice(&crc.to_le_bytes());
        v
    }

    #[test]
    fn ds4_bt_shape_needs_a_valid_crc() {
        let buf = ds4bt();
        assert_eq!(
            shape_for(crate::pad::PadModel::DualShock4, &buf),
            Some(Shape::Ds4Bt)
        );
        assert!(is_input_frame(&buf, Shape::Ds4Bt));
        let mut bad = buf.clone();
        bad[20] ^= 0xFF;
        assert_eq!(shape_for(crate::pad::PadModel::DualShock4, &bad), None);
        // The DualSense never parses it, and the DS4 USB arm never
        // claims a 0x11 frame.
        assert_eq!(shape_for(crate::pad::PadModel::DualSense, &buf), None);
    }

    /// hidclass delivers reads padded to the collection's
    /// InputReportByteLength (547 over BTHENUM): the report is the
    /// first 78 bytes, zero-filled after. Parsing must accept that.
    #[test]
    fn ds4_bt_frames_may_be_padded_by_hidclass() {
        let mut padded = vec![0u8; 547];
        padded[..78].copy_from_slice(&ds4bt());
        assert_eq!(
            shape_for(crate::pad::PadModel::DualShock4, &padded),
            Some(Shape::Ds4Bt)
        );
        // The state block still reads from the head of the frame.
        padded[7] = 0x40 | 0x08; // circle + hat neutral
        assert!(down(&padded, Shape::Ds4Bt, Btn::Circle));
    }

    #[test]
    fn ds4_bt_state_block_sits_two_bytes_after_usb() {
        let mut buf = ds4bt();
        buf[7] = 0x20 | 0x08; // cross + hat neutral (low nibble)
        buf[8] = 0x80; // R3
        buf[9] = 0x01; // PS
        buf[10] = 0x50; // L2 analog
        assert!(down(&buf, Shape::Ds4Bt, Btn::Cross));
        assert!(down(&buf, Shape::Ds4Bt, Btn::R3));
        assert!(down(&buf, Shape::Ds4Bt, Btn::Ps));
        assert!(down(&buf, Shape::Ds4Bt, Btn::L2));
        assert_eq!(hat(&buf, Shape::Ds4Bt), 8);
        // Battery at the BT offset (32), same nibble packing as USB.
        buf[32] = 0x05 | 0x10;
        let b = battery(&buf, Shape::Ds4Bt).unwrap();
        assert_eq!(b.percent, 55);
        assert_eq!(b.charge, Charge::Charging);
        // Touch: count at 35, packets from 36, last packet wins.
        buf[35] = 2;
        buf[36] = 0;
        buf[37] = 0x80; // packet 1: finger absent
        buf[45] = 5;
        buf[46] = 0x00; // packet 2: finger present (absent bit clear)
        buf[47] = 0x80;
        buf[48] = 0x55;
        buf[49] = 0x22;
        assert_eq!(touch0(&buf, Shape::Ds4Bt), Some((true, 1408, 549)));
        assert_eq!(touch_extents(Shape::Ds4Bt), (1920, 942));
    }

    #[test]
    fn ds4_keepalive_report_is_a_well_formed_0x11() {
        let r = crate::bt::ds4_keepalive_report();
        assert_eq!(r.len(), 78);
        assert_eq!(r[0], 0x11);
        assert_eq!(r[1], 0xC0);
        assert_eq!(
            crate::bt::crc32_seed(0xA2, &r[..74]),
            u32::from_le_bytes([r[74], r[75], r[76], r[77]])
        );
    }

    /// DS4 USB shares the DualSense envelope (64 B 0x01): only the
    /// model knows which parse applies — the whole point of shape_for.
    #[test]
    fn ds4_shape_needs_the_model() {
        let buf = ds4();
        assert_eq!(shape_of(&buf), Some(Shape::Usb)); // ambiguous
        assert_eq!(
            shape_for(crate::pad::PadModel::DualShock4, &buf),
            Some(Shape::Ds4Usb)
        );
        assert_eq!(
            shape_for(crate::pad::PadModel::DualSense, &buf),
            Some(Shape::Usb)
        );
        // A DualSense BT frame never parses as a DS4 shape.
        assert_eq!(
            shape_for(crate::pad::PadModel::DualShock4, &[0x31u8; 78]),
            None
        );
    }

    #[test]
    fn ds4_button_bits_and_triggers() {
        let mut buf = ds4();
        buf[5] = 0x20; // cross
        buf[6] = 0x80; // R3
        buf[7] = 0x01; // PS
        assert!(down(&buf, Shape::Ds4Usb, Btn::Cross));
        assert!(down(&buf, Shape::Ds4Usb, Btn::R3));
        assert!(down(&buf, Shape::Ds4Usb, Btn::Ps));
        assert!(!down(&buf, Shape::Ds4Usb, Btn::Square));
        assert!(!down(&buf, Shape::Ds4Usb, Btn::L1));
        buf[8] = 0x50; // L2 analog ~31 %
        assert!(down(&buf, Shape::Ds4Usb, Btn::L2));
        assert_eq!(trigger(&buf, Shape::Ds4Usb, Btn::L2), 0x50);
        assert_eq!(trigger(&buf, Shape::Ds4Usb, Btn::R2), 0);
        // DualSense offsets must not leak into the DS4 parse: the DualSense
        // face byte is 8, the DS4 face byte is 5 — bits at 8 mean nothing.
        assert!(!down(&ds4(), Shape::Ds4Usb, Btn::Cross));
    }

    #[test]
    fn ds4_touch_last_packet_wins() {
        let mut buf = ds4();
        // Two packets; only the last carries finger 0 at (1408, 549).
        buf[33] = 2;
        let set = |b: &mut Vec<u8>, base: usize, x: u16, y: u16| {
            b[base] = 0x80; // packet timestamp byte
            b[base + 1] = 0x00; // finger 0 present (the absent bit is clear)
            b[base + 2] = (x & 0xFF) as u8;
            b[base + 3] = (((x >> 8) & 0x0F) as u8) | (((y & 0x0F) as u8) << 4);
            b[base + 4] = (y >> 4) as u8;
        };
        set(&mut buf, 34, 100, 50);
        set(&mut buf, 34 + 9, 1408, 549);
        let (t, x, y) = touch0(&buf, Shape::Ds4Usb).unwrap();
        assert!(t);
        assert_eq!((x, y), (1408, 549));
        // Count 0 = lifted, not "no data".
        buf[33] = 0;
        assert_eq!(touch0(&buf, Shape::Ds4Usb), Some((false, 0, 0)));
    }

    #[test]
    fn ds4_battery_packing() {
        let mut buf = ds4();
        buf[30] = 0x05; // level 5, no cable
        let b = battery(&buf, Shape::Ds4Usb).unwrap();
        assert_eq!(b.percent, 55);
        assert_eq!(b.charge, Charge::Discharging);
        buf[30] = 0x15; // level 5 + cable bit
        assert_eq!(
            battery(&buf, Shape::Ds4Usb).unwrap().charge,
            Charge::Charging
        );
        buf[30] = 0x0B; // level 11 = full
        assert_eq!(
            battery(&buf, Shape::Ds4Usb).unwrap(),
            Battery {
                percent: 100,
                charge: Charge::Full
            }
        );
        buf[30] = 0x0E; // error state
        assert_eq!(
            battery(&buf, Shape::Ds4Usb).unwrap().charge,
            Charge::NotCharging
        );
    }

    /// DS4-compatible pads (FANTECH WGP16 and friends) announce Sony
    /// VID/PIDs but send the kernel's minimal BT report — 0x01 + the
    /// first 9 common bytes — instead of the full 0x11. Its head is
    /// byte-identical to USB, so it parses as Ds4Usb; it carries no
    /// battery byte, and hidclass padding keeps the length gate open.
    #[test]
    fn ds4_bt_minimal_report_parses_as_usb() {
        let mut mini = vec![0u8; 10];
        mini[0] = 0x01;
        mini[3] = 200; // right stick x
        mini[5] = 0x20 | 0x08; // cross + hat neutral
        mini[6] = 0x01; // L1
        assert_eq!(
            shape_for(crate::pad::PadModel::DualShock4, &mini),
            Some(Shape::Ds4Usb)
        );
        assert!(down(&mini, Shape::Ds4Usb, Btn::Cross));
        assert!(down(&mini, Shape::Ds4Usb, Btn::L1));
        assert_eq!(hat(&mini, Shape::Ds4Usb), 8);
        assert!(battery(&mini, Shape::Ds4Usb).is_none());
        let mut padded = vec![0u8; 547];
        padded[..10].copy_from_slice(&mini);
        assert_eq!(
            shape_for(crate::pad::PadModel::DualShock4, &padded),
            Some(Shape::Ds4Usb)
        );
    }
}
