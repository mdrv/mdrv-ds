//! Launcher navigation: while the launcher app holds its guard mutex,
//! the pad drives the selection grid — D-pad and the left stick (past a
//! configurable slant threshold) tap the arrow keys (hold-to-repeat,
//! xset-style like chord repeats). Which face button launches and which
//! leaves follows the dashboard's `[gui] circle_confirm` setting:
//! cross taps Enter and circle taps Escape under the Xbox layout, the
//! two swap under the PlayStation one. When the mutex is gone (launcher
//! quit or launch) the state resets and the pad goes back to being the
//! game's.
//!
//! The probe is a CreateMutexW existence check, so the daemon pays one
//! syscall per probe window, not per report. Keys go out on side
//! threads (`ffi::send_key`): a stalled HID read drops pad reports.

use crate::buttons::{self, Shape};
use crate::config::LauncherCfg;
use crate::ffi;
use std::time::{Duration, Instant};

/// One direction of the D-pad: the hat nibble it reads, the VK it taps.
struct Dir {
    hat: u8,
    vk: u16,
}

/// Hat nibbles: 0 N, 2 E, 4 S, 6 W (cardinal only — diagonals are
/// ambiguous on a list grid and the grid is 4-wide anyway).
const DIRS: [Dir; 4] = [
    Dir { hat: 0, vk: 0x26 }, // up
    Dir { hat: 4, vk: 0x28 }, // down
    Dir { hat: 6, vk: 0x25 }, // left
    Dir { hat: 2, vk: 0x27 }, // right
];

pub struct Nav {
    /// Per-direction held state from the previous report (edge detect).
    held: [bool; 4],
    /// Cross / circle held state (edge detect).
    face: [bool; 2],
    /// Next repeat-fire deadline per direction (repeats only).
    next: [Option<Instant>; 4],
    /// Cached probe result + when it was taken.
    active: bool,
    /// When the cached probe was taken; starting a second back means the
    /// first `active()` call probes right away.
    probed: Instant,
}

impl Default for Nav {
    fn default() -> Self {
        Self {
            held: [false; 4],
            face: [false; 2],
            next: [None; 4],
            active: false,
            probed: Instant::now() - Duration::from_secs(1),
        }
    }
}

/// Left-stick directions past `threshold` (a fraction of full
/// deflection), in DIRS order: up, down, left, right. Per-axis — a
/// diagonal slant past the threshold counts as both directions.
fn stick_dirs(buf: &[u8], threshold: f32) -> [bool; 4] {
    let Some([lx, ly, _, _]) = crate::deadzone::sticks(buf) else {
        return [false; 4];
    };
    // Report bytes center at 128; a larger ly pulls down.
    let dx = (f32::from(lx) - 128.0) / 127.0;
    let dy = (f32::from(ly) - 128.0) / 127.0;
    [
        -dy >= threshold,
        dy >= threshold,
        -dx >= threshold,
        dx >= threshold,
    ]
}

impl Nav {
    /// True when the launcher's guard mutex exists. Re-checked at most
    /// every 250 ms; going false resets the state machine so a direction
    /// held as the launcher closes does not keep repeating.
    pub fn active(&mut self) -> bool {
        if self.probed.elapsed() >= Duration::from_millis(250) {
            self.probed = Instant::now();
            let was = self.active;
            self.active = ffi::mutex_held_elsewhere(ffi::LAUNCHER_MUTEX_NAME);
            if was && !self.active {
                self.reset();
            }
        }
        self.active
    }

    /// Advance one report; returns the VKs to tap. The launcher config
    /// shapes it all: the stick slant that counts as a direction and
    /// the hold-repeat (first repeat after `delay_ms`, then one every
    /// `repeat_ms` while the direction stays held). `circle_confirm`
    /// (the `[gui]` key, default true) swaps the face buttons: Circle
    /// launches and Cross leaves, matching the dashboard.
    pub fn step(
        &mut self,
        buf: &[u8],
        shape: Shape,
        launcher: &LauncherCfg,
        circle_confirm: bool,
    ) -> Vec<u16> {
        let mut taps = Vec::new();
        if !self.active {
            return taps;
        }
        let now = Instant::now();
        let hat = buttons::hat(buf, shape);
        let stick = stick_dirs(buf, launcher.stick_threshold.clamp(0.0, 1.0));
        for (i, d) in DIRS.iter().enumerate() {
            let down = hat == d.hat || stick[i];
            let was = self.held[i];
            self.held[i] = down;
            if down && !was {
                self.next[i] = Some(now + Duration::from_millis(launcher.delay_ms.max(1) as u64));
                taps.push(d.vk);
            } else if down && was {
                if let Some(deadline) = self.next[i] {
                    if now >= deadline {
                        self.next[i] =
                            Some(now + Duration::from_millis(launcher.repeat_ms.max(1) as u64));
                        taps.push(d.vk);
                    }
                }
            } else {
                self.next[i] = None;
            }
        }
        // Face buttons: fire once per press, no repeat (a held Enter must
        // not re-launch through the grid). Which face button is which key
        // follows the same circle_confirm setting the dashboard reads.
        let (cross_vk, circle_vk) = if circle_confirm {
            (0x1B, 0x0D) // PlayStation layout: circle launches, cross leaves
        } else {
            (0x0D, 0x1B)
        };
        for (i, (btn, vk)) in [
            (buttons::Btn::Cross, cross_vk),
            (buttons::Btn::Circle, circle_vk),
        ]
        .into_iter()
        .enumerate()
        {
            let down = buttons::down(buf, shape, btn);
            let was = self.face[i];
            self.face[i] = down;
            if down && !was {
                taps.push(vk);
            }
        }
        taps
    }

    fn reset(&mut self) {
        self.held = [false; 4];
        self.face = [false; 2];
        self.next = [None; 4];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usb() -> Vec<u8> {
        let mut v = vec![0u8; 64];
        v[0] = 0x01;
        // Sticks centered: raw 0 reads as a full deflection.
        v[1] = 0x80;
        v[2] = 0x80;
        v[3] = 0x80;
        v[4] = 0x80;
        v
    }

    /// A report with the left stick slanted to (lx, ly).
    fn stick(lx: u8, ly: u8) -> Vec<u8> {
        let mut v = usb();
        v[1] = lx;
        v[2] = ly;
        v[8] = 0x08; // neutral hat (0 would read as hat-North = up)
        v
    }

    /// The probe is an OS call; for the state tests we pin it true.
    fn active_nav() -> Nav {
        let mut n = Nav::default();
        n.active = true;
        n
    }

    #[test]
    fn hat_reads_the_nibble() {
        let mut buf = usb();
        buf[8] = 0x24; // hat 4 (S) + cross bit in the high nibble
        assert_eq!(buttons::hat(&buf, Shape::Usb), 4);
        buf[8] = 0x08; // neutral
        assert_eq!(buttons::hat(&buf, Shape::Usb), 8);
        assert_eq!(buttons::hat(&buf[..4], Shape::Usb), 8);
    }

    #[test]
    fn an_inactive_bridge_taps_nothing() {
        let mut buf = usb();
        buf[8] = 0x20; // cross down
        let mut n = Nav::default();
        assert!(n
            .step(&buf, Shape::Usb, &LauncherCfg::default(), false)
            .is_empty());
    }

    #[test]
    fn a_direction_tap_fires_once_then_repeats_on_schedule() {
        let mut n = active_nav();
        let mut buf = usb();
        buf[8] = 0x04; // hat S
                       // First report: press edge fires at once.
        assert_eq!(
            n.step(&buf, Shape::Usb, &LauncherCfg::default(), false),
            vec![0x28]
        );
        // Held: inside the delay, nothing.
        assert!(n
            .step(&buf, Shape::Usb, &LauncherCfg::default(), false)
            .is_empty());
        // Held past the delay: one repeat, then quiet until the period.
        std::thread::sleep(Duration::from_millis(410));
        assert_eq!(
            n.step(&buf, Shape::Usb, &LauncherCfg::default(), false),
            vec![0x28]
        );
        assert!(n
            .step(&buf, Shape::Usb, &LauncherCfg::default(), false)
            .is_empty());
        std::thread::sleep(Duration::from_millis(115));
        assert_eq!(
            n.step(&buf, Shape::Usb, &LauncherCfg::default(), false),
            vec![0x28]
        );
        // Released: re-arms.
        buf[8] = 0x08;
        assert!(n
            .step(&buf, Shape::Usb, &LauncherCfg::default(), false)
            .is_empty());
        buf[8] = 0x04;
        assert_eq!(
            n.step(&buf, Shape::Usb, &LauncherCfg::default(), false),
            vec![0x28]
        );
    }

    #[test]
    fn diagonals_are_ignored() {
        let mut n = active_nav();
        let mut buf = usb();
        buf[8] = 0x01; // NE
        assert!(n
            .step(&buf, Shape::Usb, &LauncherCfg::default(), false)
            .is_empty());
        buf[8] = 0x05; // SW
        assert!(n
            .step(&buf, Shape::Usb, &LauncherCfg::default(), false)
            .is_empty());
    }

    #[test]
    fn cross_is_enter_and_circle_is_escape_once_each() {
        let mut n = active_nav();
        let mut buf = usb();
        buf[8] = 0x28; // cross + neutral hat (face bits ride the high nibble)
        assert_eq!(
            n.step(&buf, Shape::Usb, &LauncherCfg::default(), false),
            vec![0x0D]
        );
        // Held cross does not re-fire.
        assert!(n
            .step(&buf, Shape::Usb, &LauncherCfg::default(), false)
            .is_empty());
        buf[8] = 0x48; // circle (cross released)
        assert_eq!(
            n.step(&buf, Shape::Usb, &LauncherCfg::default(), false),
            vec![0x1B]
        );
        buf[8] = 0x68; // cross + circle together: only the cross edge
        assert_eq!(
            n.step(&buf, Shape::Usb, &LauncherCfg::default(), false),
            vec![0x0D]
        );
        buf[8] = 0x08;
        assert!(n
            .step(&buf, Shape::Usb, &LauncherCfg::default(), false)
            .is_empty());
        // Fresh press after release fires again.
        buf[8] = 0x28;
        assert_eq!(
            n.step(&buf, Shape::Usb, &LauncherCfg::default(), false),
            vec![0x0D]
        );
    }

    #[test]
    fn circle_confirm_launches_with_circle_and_leaves_with_cross() {
        let mut n = active_nav();
        let mut buf = usb();
        buf[8] = 0x28; // cross
        assert_eq!(
            n.step(&buf, Shape::Usb, &LauncherCfg::default(), true),
            vec![0x1B] // cross leaves
        );
        buf[8] = 0x48; // circle
        assert_eq!(
            n.step(&buf, Shape::Usb, &LauncherCfg::default(), true),
            vec![0x0D] // circle launches
        );
    }

    #[test]
    fn a_reset_re_arms_the_holds() {
        let mut n = active_nav();
        let mut buf = usb();
        buf[8] = 0x04; // hat S held
        assert_eq!(
            n.step(&buf, Shape::Usb, &LauncherCfg::default(), false),
            vec![0x28]
        );
        // The launcher closing resets the state machine (`active()`'s
        // falling edge), so the direction counts as freshly pressed if
        // the launcher comes back while it is still held.
        n.reset();
        assert_eq!(
            n.step(&buf, Shape::Usb, &LauncherCfg::default(), false),
            vec![0x28]
        );
    }

    #[test]
    fn the_left_stick_navigates_and_repeats() {
        let mut n = active_nav();
        let mut buf = stick(0xFF, 0x80); // full right
        assert_eq!(
            n.step(&buf, Shape::Usb, &LauncherCfg::default(), false),
            vec![0x27]
        );
        // Held past the delay: repeats like the D-pad.
        assert!(n
            .step(&buf, Shape::Usb, &LauncherCfg::default(), false)
            .is_empty());
        std::thread::sleep(Duration::from_millis(410));
        assert_eq!(
            n.step(&buf, Shape::Usb, &LauncherCfg::default(), false),
            vec![0x27]
        );
        // A diagonal slant counts as both directions at once.
        let diag = stick(0xFF, 0x30); // right + up
        let mut n2 = active_nav();
        let mut taps = n2.step(&diag, Shape::Usb, &LauncherCfg::default(), false);
        taps.sort_unstable();
        assert_eq!(taps, vec![0x26, 0x27]); // up + right
    }

    #[test]
    fn a_small_stick_slant_navigates_nothing() {
        let mut n = active_nav();
        // 0xA0 ≈ a quarter deflection, under the 0.5 default.
        let buf = stick(0xA0, 0x80);
        assert!(n
            .step(&buf, Shape::Usb, &LauncherCfg::default(), false)
            .is_empty());
    }

    #[test]
    fn the_stick_threshold_is_configurable() {
        let mut n = active_nav();
        let buf = stick(0xA0, 0x80); // the same quarter deflection
        let cfg = LauncherCfg {
            stick_threshold: 0.2,
            ..Default::default()
        };
        assert_eq!(n.step(&buf, Shape::Usb, &cfg, false), vec![0x27]);
    }
}
