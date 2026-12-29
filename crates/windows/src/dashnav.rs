//! Dashboard navigation: while the dashboard window has the focus (the
//! GUI says so over the pipe, `nav-on` / `nav-off`), P1's plain buttons
//! drive the dashboard instead of the game. The daemon synthesizes no
//! keys here: it pushes abstract nav events (`{"event":"nav","k":"u"}`)
//! and the GUI moves its own focus. Nothing leaks to whatever else is
//! on screen, and the repeat timing is the daemon's (its read loop sees
//! every report).
//!
//! PS-led chords keep priority. While PS is held nothing is emitted and
//! every button physically held is remembered as already held, so
//! releasing PS never turns the chord's own button into a fresh nav
//! press (PS+Triangle opens the dashboard; Triangle must not also fire
//! inside it).

use crate::buttons::{self, Btn, Shape};
use std::time::{Duration, Instant};

/// A dashboard nav event: buttons in the order they sit on the pad,
/// then the right stick's scroll / sideways codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavKey {
    Up,
    Down,
    Left,
    Right,
    /// Cross.
    Confirm,
    /// Circle.
    Back,
    /// Triangle.
    Triangle,
    /// Square.
    Square,
    Options,
    /// Create on the DualSense, Share on the DualShock 4.
    Share,
    L1,
    R1,
    L3,
    R3,
    L2,
    R2,
    /// Right stick pushed up: the dashboard's scroll.
    ScrollUp,
    /// Right stick pushed down.
    ScrollDown,
    /// Right stick pushed left: moves the keyboard window sideways.
    ScrollLeft,
    /// Right stick pushed right.
    ScrollRight,
}

impl NavKey {
    /// The wire code (`"k"`): Xbox-style names, the vocabulary every
    /// gamepad UI already uses.
    pub fn code(self) -> &'static str {
        match self {
            NavKey::Up => "u",
            NavKey::Down => "d",
            NavKey::Left => "l",
            NavKey::Right => "r",
            NavKey::Confirm => "a",
            NavKey::Back => "b",
            NavKey::Triangle => "y",
            NavKey::Square => "x",
            NavKey::Options => "start",
            NavKey::Share => "view",
            NavKey::L1 => "lb",
            NavKey::R1 => "rb",
            NavKey::L3 => "ls",
            NavKey::R3 => "rs",
            NavKey::L2 => "lt",
            NavKey::R2 => "rt",
            NavKey::ScrollUp => "su",
            NavKey::ScrollDown => "sd",
            NavKey::ScrollLeft => "sl",
            NavKey::ScrollRight => "sr",
        }
    }

    /// Parses a wire code back.
    pub fn parse(code: &str) -> Option<NavKey> {
        Some(match code {
            "u" => NavKey::Up,
            "d" => NavKey::Down,
            "l" => NavKey::Left,
            "r" => NavKey::Right,
            "a" => NavKey::Confirm,
            "b" => NavKey::Back,
            "y" => NavKey::Triangle,
            "x" => NavKey::Square,
            "start" => NavKey::Options,
            "view" => NavKey::Share,
            "lb" => NavKey::L1,
            "rb" => NavKey::R1,
            "ls" => NavKey::L3,
            "rs" => NavKey::R3,
            "lt" => NavKey::L2,
            "rt" => NavKey::R2,
            "su" => NavKey::ScrollUp,
            "sd" => NavKey::ScrollDown,
            "sl" => NavKey::ScrollLeft,
            "sr" => NavKey::ScrollRight,
            _ => return None,
        })
    }
}

/// A held direction repeats after this long, then at [`REPEAT_PERIOD`].
/// Menu pace: fast enough to cross a list, slow enough to stop on one
/// row.
pub const REPEAT_DELAY: Duration = Duration::from_millis(350);
pub const REPEAT_PERIOD: Duration = Duration::from_millis(90);

/// Left-stick deflection (fraction of full) that counts as a direction.
/// The same slant the launcher grid uses by default.
const STICK_THRESHOLD: f32 = 0.5;

/// Trigger pull that counts as a press (the chord engine's default).
const TRIGGER_AT: u8 = 0x40;

/// The eight held directions, in [`dirs`] order: the first four
/// navigate, the last four scroll the page and move the keyboard
/// window sideways.
const DIR_KEYS: [NavKey; 8] = [
    NavKey::Up,
    NavKey::Down,
    NavKey::Left,
    NavKey::Right,
    NavKey::ScrollUp,
    NavKey::ScrollDown,
    NavKey::ScrollLeft,
    NavKey::ScrollRight,
];

/// Edge-triggered buttons: (pad button, nav key).
const BUTTONS: [(Btn, NavKey); 12] = [
    (Btn::Cross, NavKey::Confirm),
    (Btn::Circle, NavKey::Back),
    (Btn::Triangle, NavKey::Triangle),
    (Btn::Square, NavKey::Square),
    (Btn::Options, NavKey::Options),
    (Btn::Create, NavKey::Share),
    (Btn::L1, NavKey::L1),
    (Btn::R1, NavKey::R1),
    (Btn::L3, NavKey::L3),
    (Btn::R3, NavKey::R3),
    (Btn::L2, NavKey::L2),
    (Btn::R2, NavKey::R2),
];

/// Up, down, left, right from the D-pad (diagonals count as both of
/// their cardinal directions) or the left stick, then scroll up/down
/// from the right stick (which also moves the keyboard window
/// sideways).
fn dirs(buf: &[u8], shape: Shape) -> [bool; 8] {
    // 8 is neutral (and a DS4's low nibble can hold larger junk).
    let (up, right, down, left) = match buttons::hat(buf, shape) {
        0 => (true, false, false, false),
        1 => (true, true, false, false),
        2 => (false, true, false, false),
        3 => (false, true, true, false),
        4 => (false, false, true, false),
        5 => (false, false, true, true),
        6 => (false, false, false, true),
        7 => (true, false, false, true),
        _ => (false, false, false, false),
    };
    let mut d = [up, down, left, right, false, false, false, false];
    // Sticks: USB puts LX/LY at 1 (DualSense and DS4 alike), the DualSense
    // over BT at 2, the DS4 over BT at 3; RX/RY follow right behind.
    let stick_off = match shape {
        Shape::Usb | Shape::Ds4Usb => 1,
        Shape::Bt => 2,
        Shape::Ds4Bt => 3,
    };
    if let Some(s) = buf.get(stick_off..stick_off + 4) {
        // Report bytes center at 128; a larger LY pulls down.
        let dx = (f32::from(s[0]) - 128.0) / 127.0;
        let dy = (f32::from(s[1]) - 128.0) / 127.0;
        d[0] |= -dy >= STICK_THRESHOLD;
        d[1] |= dy >= STICK_THRESHOLD;
        d[2] |= -dx >= STICK_THRESHOLD;
        d[3] |= dx >= STICK_THRESHOLD;
        // The right stick scrolls like the left one walks, and moves
        // the keyboard window sideways.
        let ry = (f32::from(s[3]) - 128.0) / 127.0;
        d[4] |= -ry >= STICK_THRESHOLD;
        d[5] |= ry >= STICK_THRESHOLD;
        let rx = (f32::from(s[2]) - 128.0) / 127.0;
        d[6] |= -rx >= STICK_THRESHOLD;
        d[7] |= rx >= STICK_THRESHOLD;
    }
    d
}

fn pressed(buf: &[u8], shape: Shape, b: Btn) -> bool {
    if matches!(b, Btn::L2 | Btn::R2) {
        buttons::trigger(buf, shape, b) > TRIGGER_AT
    } else {
        buttons::down(buf, shape, b)
    }
}

/// One pad's dashboard-nav state machine (edge and repeat tracking).
#[derive(Debug)]
pub struct DashNav {
    held_dir: [bool; DIR_KEYS.len()],
    held: [bool; BUTTONS.len()],
    next: [Option<Instant>; DIR_KEYS.len()],
}

impl Default for DashNav {
    fn default() -> Self {
        Self {
            held_dir: [false; DIR_KEYS.len()],
            held: [false; BUTTONS.len()],
            next: [None; DIR_KEYS.len()],
        }
    }
}

impl DashNav {
    /// Forgets everything held: the next report's presses are edges.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Takes `buf` as the already-held state without emitting anything:
    /// call it when navigation turns on, so the button that opened the
    /// dashboard does not fire inside it.
    pub fn prime(&mut self, buf: &[u8], shape: Shape) {
        self.held_dir = dirs(buf, shape);
        for (i, (b, _)) in BUTTONS.iter().enumerate() {
            self.held[i] = pressed(buf, shape, *b);
        }
        self.next = [None; DIR_KEYS.len()];
    }

    /// Advance one report; returns the nav events it produced. Empty
    /// while PS is held (chords own the pad then).
    pub fn step(&mut self, buf: &[u8], shape: Shape) -> Vec<NavKey> {
        let mut out = Vec::new();
        if buttons::down(buf, shape, Btn::Ps) {
            self.prime(buf, shape);
            return out;
        }
        let now = Instant::now();
        let d = dirs(buf, shape);
        for (i, key) in DIR_KEYS.iter().enumerate() {
            let was = self.held_dir[i];
            self.held_dir[i] = d[i];
            if d[i] && !was {
                self.next[i] = Some(now + REPEAT_DELAY);
                out.push(*key);
            } else if d[i] && was {
                if let Some(deadline) = self.next[i] {
                    if now >= deadline {
                        self.next[i] = Some(now + REPEAT_PERIOD);
                        out.push(*key);
                    }
                }
            } else {
                self.next[i] = None;
            }
        }
        // Buttons fire once per press: a held Confirm must not re-fire
        // (or walk out of a row it just activated).
        for (i, (b, key)) in BUTTONS.iter().enumerate() {
            let down = pressed(buf, shape, *b);
            let was = self.held[i];
            self.held[i] = down;
            if down && !was {
                out.push(*key);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A DualSense USB input report, sticks centered, nothing held.
    fn usb() -> Vec<u8> {
        let mut v = vec![0u8; 64];
        v[0] = 0x01;
        v[1] = 0x80;
        v[2] = 0x80;
        v[3] = 0x80;
        v[4] = 0x80;
        v[8] = 0x08; // neutral hat (0 would read as hat-North = up)
        v
    }

    fn sorted(mut k: Vec<NavKey>) -> Vec<NavKey> {
        k.sort_by_key(|k| k.code());
        k
    }

    #[test]
    fn codes_round_trip() {
        for k in [
            NavKey::Up,
            NavKey::Down,
            NavKey::Left,
            NavKey::Right,
            NavKey::Confirm,
            NavKey::Back,
            NavKey::Triangle,
            NavKey::Square,
            NavKey::Options,
            NavKey::Share,
            NavKey::L1,
            NavKey::R1,
            NavKey::L3,
            NavKey::R3,
            NavKey::L2,
            NavKey::R2,
            NavKey::ScrollUp,
            NavKey::ScrollDown,
            NavKey::ScrollLeft,
            NavKey::ScrollRight,
        ] {
            assert_eq!(NavKey::parse(k.code()), Some(k));
        }
        assert_eq!(NavKey::parse("nope"), None);
    }

    #[test]
    fn the_right_stick_scrolls_and_repeats() {
        let mut n = DashNav::default();
        let mut buf = usb();
        buf[4] = 0xFF; // RY full down
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::ScrollDown]);
        // Held: quiet until the repeat deadline, then repeating.
        assert!(n.step(&buf, Shape::Usb).is_empty());
        std::thread::sleep(Duration::from_millis(360));
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::ScrollDown]);
        // PS held silences scrolling like everything else.
        buf[10] = 0x01; // PS
        assert!(n.step(&buf, Shape::Usb).is_empty());
        // Released it re-arms; the other way is its own edge.
        buf[10] = 0x00;
        buf[4] = 0x80;
        assert!(n.step(&buf, Shape::Usb).is_empty());
        buf[4] = 0x00; // RY full up
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::ScrollUp]);
        // A centered right stick scrolls nowhere.
        assert!(n.step(&buf, Shape::Usb).is_empty());
    }

    #[test]
    fn the_right_stick_also_moves_sideways() {
        let mut n = DashNav::default();
        let mut buf = usb();
        buf[3] = 0xFF; // RX full right
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::ScrollRight]);
        // Held: quiet until the repeat deadline, then repeating.
        assert!(n.step(&buf, Shape::Usb).is_empty());
        std::thread::sleep(Duration::from_millis(360));
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::ScrollRight]);
        // Back at center nothing moves.
        buf[3] = 0x80;
        assert!(n.step(&buf, Shape::Usb).is_empty());
        // Full left is its own edge.
        buf[3] = 0x00; // RX full left
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::ScrollLeft]);
        assert!(n.step(&buf, Shape::Usb).is_empty());
    }

    #[test]
    fn ps_held_silences_nav_and_leaves_no_edge() {
        let mut n = DashNav::default();
        // PS + triangle: the chord that opens the dashboard.
        let mut buf = usb();
        buf[8] = 0x88;
        buf[10] = 0x01;
        assert!(n.step(&buf, Shape::Usb).is_empty());
        // PS released, triangle still down: must not read as a press.
        buf[10] = 0x00;
        assert!(n.step(&buf, Shape::Usb).is_empty());
        // Released and pressed again: one edge.
        buf[8] = 0x08;
        assert!(n.step(&buf, Shape::Usb).is_empty());
        buf[8] = 0x88;
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::Triangle]);
    }

    #[test]
    fn a_direction_fires_once_then_repeats_on_schedule() {
        let mut n = DashNav::default();
        let mut buf = usb();
        buf[8] = 0x04; // hat S
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::Down]);
        // Held: inside the delay, nothing.
        assert!(n.step(&buf, Shape::Usb).is_empty());
        std::thread::sleep(Duration::from_millis(360));
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::Down]);
        assert!(n.step(&buf, Shape::Usb).is_empty());
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::Down]);
        // Released: re-arms.
        buf[8] = 0x08;
        assert!(n.step(&buf, Shape::Usb).is_empty());
        buf[8] = 0x04;
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::Down]);
    }

    #[test]
    fn diagonals_are_both_directions_and_turning_keeps_the_shared_one() {
        let mut n = DashNav::default();
        let mut buf = usb();
        buf[8] = 0x00; // N
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::Up]);
        buf[8] = 0x01; // NE: up stays held, right is a fresh press
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::Right]);
        buf[8] = 0x03; // SE: up released, down pressed
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::Down]);
        let mut fresh = DashNav::default();
        assert_eq!(
            sorted(fresh.step(&buf, Shape::Usb)),
            vec![NavKey::Down, NavKey::Right]
        );
    }

    #[test]
    fn buttons_are_press_edges() {
        let mut n = DashNav::default();
        let mut buf = usb();
        buf[8] = 0x28; // cross
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::Confirm]);
        assert!(n.step(&buf, Shape::Usb).is_empty()); // held: no re-fire
        buf[8] = 0x48; // circle
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::Back]);
        buf[8] = 0x08;
        buf[9] = 0x01; // L1
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::L1]);
        buf[9] = 0x00;
        buf[5] = 0xFF; // L2 past the threshold
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::L2]);
        buf[5] = 0x10; // a light pull is not a press
        assert!(n.step(&buf, Shape::Usb).is_empty());
    }

    #[test]
    fn the_stick_navigates_like_the_dpad_on_every_shape() {
        let mut n = DashNav::default();
        let mut buf = usb();
        buf[1] = 0xFF; // full right
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::Right]);
        // A small slant navigates nothing.
        let mut n = DashNav::default();
        buf[1] = 0xA0;
        assert!(n.step(&buf, Shape::Usb).is_empty());
        // DS4 USB carries the sticks at the same offsets; DS4 BT two
        // bytes later.
        let mut ds4 = vec![0u8; 64];
        ds4[0] = 0x01;
        ds4[1] = 0x80;
        ds4[2] = 0x80;
        ds4[3] = 0x80;
        ds4[4] = 0x80;
        ds4[5] = 0x08;
        ds4[1] = 0x00; // full left
        let mut n = DashNav::default();
        assert_eq!(n.step(&ds4, Shape::Ds4Usb), vec![NavKey::Left]);
        let mut ds4bt = vec![0u8; 78];
        ds4bt[0] = 0x11;
        ds4bt[3] = 0x80; // LX
        ds4bt[4] = 0x00; // LY full up
        ds4bt[5] = 0x80;
        ds4bt[6] = 0x80;
        ds4bt[7] = 0x08;
        let mut n = DashNav::default();
        assert_eq!(n.step(&ds4bt, Shape::Ds4Bt), vec![NavKey::Up]);
    }

    #[test]
    fn priming_takes_held_buttons_as_already_held() {
        let mut n = DashNav::default();
        let mut buf = usb();
        buf[8] = 0x88; // triangle down when the dashboard took the focus
        n.prime(&buf, Shape::Usb);
        assert!(n.step(&buf, Shape::Usb).is_empty());
        buf[8] = 0x08;
        assert!(n.step(&buf, Shape::Usb).is_empty());
        buf[8] = 0x88;
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::Triangle]);
        // reset() is the other way round: everything is an edge again.
        n.reset();
        assert_eq!(n.step(&buf, Shape::Usb), vec![NavKey::Triangle]);
    }
}
