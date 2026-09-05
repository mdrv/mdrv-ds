//! Touchpad-to-cursor via SendInput: absolute (pad = desktop) or
//! laptop-style RELATIVE mode with tap-to-click, drag and long-press
//! right click. Decision logic lives in `TouchState` (pure, testable);
//! the SendInput plumbing is in the free functions.

use std::ffi::c_void;
use std::time::{Duration, Instant};

const MOUSEEVENTF_MOVE: u32 = 0x0000_0001;
const MOUSEEVENTF_ABSOLUTE: u32 = 0x0000_8000;
const MOUSEEVENTF_VIRTUALDESK: u32 = 0x0000_4000;
const MOUSEEVENTF_LEFTDOWN: u32 = 0x0000_0002;
const MOUSEEVENTF_LEFTUP: u32 = 0x0000_0004;
const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0000_0008;
const MOUSEEVENTF_RIGHTUP: u32 = 0x0000_0010;
const SM_XVIRTUALSCREEN: i32 = 76;
const SM_YVIRTUALSCREEN: i32 = 77;
const SM_CXVIRTUALSCREEN: i32 = 78;
const SM_CYVIRTUALSCREEN: i32 = 79;

#[repr(C)]
struct MouseInput {
    dx: i32,
    dy: i32,
    mouse_data: i32,
    dw_flags: u32,
    time: u32,
    dw_extra_info: usize,
}

#[repr(C)]
struct InputUnion {
    r#type: u32,
    _pad: u16,
    _wlen: u16,
    mi: MouseInput,
}

#[link(name = "user32")]
extern "system" {
    fn SendInput(c_inputs: i32, p_inputs: *mut InputUnion, cb_size: i32) -> u32;
    fn GetSystemMetrics(n_index: i32) -> i32;
}

/// Move the cursor to normalized desktop coordinates (0.0-1.0).
pub fn move_normalized(nx: f64, ny: f64) {
    let x0 = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let y0 = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let w = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(1);
    let h = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(1);
    let nx = nx.clamp(0.0, 1.0);
    let ny = ny.clamp(0.0, 1.0);
    let abs_x = (((x0 as f64 + nx * w as f64) * 65535.0) / (w as f64 - 1.0).max(1.0)) as i32;
    let abs_y = (((y0 as f64 + ny * h as f64) * 65535.0) / (h as f64 - 1.0).max(1.0)) as i32;
    let mut input = InputUnion {
        r#type: 0, // INPUT_MOUSE
        _pad: 0,
        _wlen: 0,
        mi: MouseInput {
            dx: abs_x,
            dy: abs_y,
            mouse_data: 0,
            dw_flags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            time: 0,
            dw_extra_info: 0,
        },
    };
    unsafe {
        SendInput(1, &mut input, std::mem::size_of::<InputUnion>() as i32);
    }
    let _ = 0 as *const c_void;
}

/// Map pad touch coordinates (0..1920, 0..1080, with a dead margin) to
/// normalized desktop coordinates.
pub fn map_touch(x: u16, y: u16, margin: u16) -> (f64, f64) {
    let (x0, y0) = (margin as f64, margin as f64);
    let (x1, y1) = ((1920 - margin) as f64, (1080 - margin) as f64);
    let nx = (x as f64 - x0) / (x1 - x0);
    let ny = (y as f64 - y0) / (y1 - y0);
    (nx.clamp(0.0, 1.0), ny.clamp(0.0, 1.0))
}

/// Relative cursor move (pointer-accel-free; engine pre-accumulates
/// sub-pixel residue, values arrive pre-scaled).
pub fn move_relative(dx: i32, dy: i32) {
    if dx == 0 && dy == 0 {
        return;
    }
    let mut input = InputUnion {
        r#type: 0,
        _pad: 0,
        _wlen: 0,
        mi: MouseInput {
            dx,
            dy,
            mouse_data: 0,
            dw_flags: MOUSEEVENTF_MOVE,
            time: 0,
            dw_extra_info: 0,
        },
    };
    unsafe {
        SendInput(1, &mut input, std::mem::size_of::<InputUnion>() as i32);
    }
}

fn mouse_button(flags: u32) {
    let mut input = InputUnion {
        r#type: 0,
        _pad: 0,
        _wlen: 0,
        mi: MouseInput {
            dx: 0,
            dy: 0,
            mouse_data: 0,
            dw_flags: flags,
            time: 0,
            dw_extra_info: 0,
        },
    };
    unsafe {
        SendInput(1, &mut input, std::mem::size_of::<InputUnion>() as i32);
    }
}

pub fn click_left(down: bool) {
    mouse_button(if down { MOUSEEVENTF_LEFTDOWN } else { MOUSEEVENTF_LEFTUP });
}

pub fn click_right(down: bool) {
    mouse_button(if down { MOUSEEVENTF_RIGHTDOWN } else { MOUSEEVENTF_RIGHTUP });
}

// ---- touchpad state machine (pure; unit-tested) ---------------------------

/// One decision out of `TouchState::step`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TouchAction {
    MoveRel(f64, f64),
    LeftDown,
    LeftUp,
    LeftClick,
    RightClick,
}

/// Tunables (mirrors `[daemon]` touch keys).
#[derive(Debug, Clone, Copy)]
pub struct TouchCfg {
    /// Relative-mode gain (pad pixels -> cursor pixels).
    pub sens: f64,
    /// Surface tap shorter than this counts as a left click.
    pub tap_ms: u64,
    /// Physical press held this long becomes a right click.
    pub long_ms: u64,
    /// Tap must move less than this many pad pixels.
    pub tap_move: f64,
    /// Press + more movement than this = drag (left held).
    pub drag_move: f64,
}

impl Default for TouchCfg {
    fn default() -> Self {
        Self { sens: 1.5, tap_ms: 200, long_ms: 450, tap_move: 25.0, drag_move: 40.0 }
    }
}

/// Laptop-style touchpad state: relative movement, tap-to-click,
/// press-drag, long-press right click. Feed one frame per report.
#[derive(Default)]
pub struct TouchState {
    last: Option<(f64, f64)>,
    resid: (f64, f64),
    down_since: Option<Instant>,
    moved: f64,
    btn_since: Option<Instant>,
    btn_drag: bool,
    btn_right_fired: bool,
    held_left: bool,
}

impl TouchState {
    /// Feed one report. `t0` = finger position when touching.
    /// `btn` = physical touchpad-button state. `ps` held => inert
    /// (chords own the pad then).
    pub fn step(
        &mut self,
        t0: Option<(u16, u16)>,
        btn: bool,
        ps: bool,
        now: Instant,
        cfg: &TouchCfg,
    ) -> Vec<TouchAction> {
        let mut out = Vec::new();
        if ps {
            // chords own the pad while PS is held; reset motion context
            self.last = None;
            self.down_since = None;
            self.btn_since = None;
            if self.held_left {
                self.held_left = false;
                out.push(TouchAction::LeftUp);
            }
            return out;
        }
        let btn_was = self.btn_since.is_some();
        if btn && self.btn_since.is_none() {
            self.btn_since = Some(now);
            self.btn_drag = false;
            self.btn_right_fired = false;
        }
        if !btn && btn_was {
            // physical release
            if self.held_left {
                self.held_left = false;
                out.push(TouchAction::LeftUp);
            } else if let Some(t) = self.btn_since {
                let dur = now.duration_since(t);
                if !self.btn_right_fired && dur < Duration::from_millis(cfg.long_ms) {
                    out.push(TouchAction::LeftClick);
                }
            }
            self.btn_since = None;
        }
        if let (Some(t), true) = (self.btn_since, btn) {
            let dur = now.duration_since(t);
            if !self.btn_right_fired
                && !self.btn_drag
                && dur >= Duration::from_millis(cfg.long_ms)
                && self.moved < cfg.drag_move
            {
                self.btn_right_fired = true;
                out.push(TouchAction::RightClick);
            }
        }
        match (self.last, t0) {
            (Some((px, py)), Some((x, y))) => {
                let (dx, dy) = ((x as f64 - px), (y as f64 - py));
                self.moved += dx.abs() + dy.abs();
                if self.btn_since.is_some() && !self.btn_drag && self.moved >= cfg.drag_move {
                    // press + move = drag: left goes down and stays
                    self.btn_drag = true;
                    self.held_left = true;
                    out.push(TouchAction::LeftDown);
                }
                let ax = dx * cfg.sens + self.resid.0;
                let ay = dy * cfg.sens + self.resid.1;
                let mx = ax.trunc();
                let my = ay.trunc();
                self.resid = (ax - mx, ay - my);
                if mx != 0.0 || my != 0.0 {
                    out.push(TouchAction::MoveRel(mx, my));
                }
                self.last = Some((x as f64, y as f64));
            }
            (None, Some((x, y))) => {
                self.last = Some((x as f64, y as f64));
                self.down_since = Some(now);
                self.moved = 0.0;
            }
            (Some(_), None) => {
                // finger lift: tap-to-click (no physical press involved)
                if self.btn_since.is_none() {
                    if let Some(since) = self.down_since {
                        let dur = now.duration_since(since);
                        if dur < Duration::from_millis(cfg.tap_ms) && self.moved < cfg.tap_move {
                            out.push(TouchAction::LeftClick);
                        }
                    }
                }
                self.last = None;
                self.down_since = None;
                self.moved = 0.0;
            }
            (None, None) => {}
        }
        out
    }
}

/// Execute a decision batch against the real cursor.
pub fn apply(actions: &[TouchAction]) {
    for a in actions {
        match *a {
            TouchAction::MoveRel(dx, dy) => move_relative(dx as i32, dy as i32),
            TouchAction::LeftDown => click_left(true),
            TouchAction::LeftUp => click_left(false),
            TouchAction::LeftClick => {
                click_left(true);
                click_left(false);
            }
            TouchAction::RightClick => {
                click_right(true);
                click_right(false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> TouchCfg {
        TouchCfg::default()
    }

    #[test]
    fn relative_move_accumulates_subpixel() {
        let mut s = TouchState::default();
        let t0 = Instant::now();
        let c = cfg();
        assert!(s.step(Some((1000, 500)), false, false, t0, &c).is_empty());
        // +2 px right, +1 px down at sens 1.5 -> 3.0, 1.5: emits integers,
        // keeps the 0.5 y residue
        let acts = s.step(Some((1002, 501)), false, false, t0 + Duration::from_millis(10), &c);
        assert_eq!(acts, vec![TouchAction::MoveRel(3.0, 1.0)]);
        // residue + next 1 px y = 2.0 -> emits 2 (sub-pixel carry-over)
        let acts = s.step(Some((1002, 502)), false, false, t0 + Duration::from_millis(20), &c);
        assert_eq!(acts, vec![TouchAction::MoveRel(0.0, 2.0)]);
    }

    #[test]
    fn tap_clicks_left() {
        let mut s = TouchState::default();
        let t0 = Instant::now();
        let c = cfg();
        let _ = s.step(Some((500, 500)), false, false, t0, &c);
        let acts = s.step(None, false, false, t0 + Duration::from_millis(80), &c);
        assert_eq!(acts, vec![TouchAction::LeftClick]);
    }

    #[test]
    fn long_tap_or_moved_tap_is_not_click() {
        let mut s = TouchState::default();
        let t0 = Instant::now();
        let c = cfg();
        let _ = s.step(Some((500, 500)), false, false, t0, &c);
        let acts = s.step(None, false, false, t0 + Duration::from_millis(300), &c);
        assert!(acts.is_empty(), "slow lift is not a tap");
        let mut s = TouchState::default();
        let _ = s.step(Some((500, 500)), false, false, t0, &c);
        let _ = s.step(Some((700, 500)), false, false, t0 + Duration::from_millis(20), &c);
        let acts = s.step(None, false, false, t0 + Duration::from_millis(50), &c);
        assert!(acts.is_empty(), "moving touch is not a tap");
    }

    #[test]
    fn short_press_clicks_long_press_rights() {
        let mut s = TouchState::default();
        let t0 = Instant::now();
        let c = cfg();
        let _ = s.step(Some((500, 500)), true, false, t0, &c);
        let acts = s.step(Some((500, 500)), false, false, t0 + Duration::from_millis(100), &c);
        assert_eq!(acts, vec![TouchAction::LeftClick]);
        let mut s = TouchState::default();
        let _ = s.step(Some((500, 500)), true, false, t0, &c);
        let acts = s.step(Some((500, 500)), true, false, t0 + Duration::from_millis(500), &c);
        assert_eq!(acts, vec![TouchAction::RightClick]);
    }

    #[test]
    fn press_and_move_drags() {
        let mut s = TouchState::default();
        let t0 = Instant::now();
        let c = cfg();
        let _ = s.step(Some((500, 500)), true, false, t0, &c);
        // big movement while held -> left goes down (drag)
        let acts = s.step(Some((600, 500)), true, false, t0 + Duration::from_millis(30), &c);
        assert!(acts.contains(&TouchAction::LeftDown));
        // release after drag -> left up, NO click
        let acts = s.step(Some((600, 500)), false, false, t0 + Duration::from_millis(60), &c);
        assert_eq!(acts, vec![TouchAction::LeftUp]);
    }

    #[test]
    fn ps_held_is_inert() {
        let mut s = TouchState::default();
        let t0 = Instant::now();
        let c = cfg();
        let _ = s.step(Some((500, 500)), false, false, t0, &c);
        let acts = s.step(None, false, true, t0 + Duration::from_millis(50), &c);
        assert!(acts.is_empty(), "chords own the pad while PS is held");
        // and the touch context was reset: next frame sees a fresh touch
        let _ = s.step(Some((500, 500)), false, false, t0 + Duration::from_millis(60), &c);
        let acts = s.step(None, false, false, t0 + Duration::from_millis(90), &c);
        assert_eq!(acts, vec![TouchAction::LeftClick]);
    }
}
