//! Pinned game windows: a chord (`mdrv:pin`) pins whatever window has
//! focus — the game — and it stays on top of pop-ups (terminals, chats,
//! updaters) until the chord fires again.
//!
//! Two layers, because "on top" alone is not "uninterruptable":
//! - **Top-most** is reasserted every second: games drop the style when
//!   they restore from exclusive fullscreen or recreate their swap
//!   chain, and a reassert is one `SetWindowPos` call.
//! - **Focus guard** (config `[daemon] focus_guard`, default on): when
//!   a pop-up steals the foreground, the daemon re-foregrounds the
//!   pinned window with the `AttachThreadInput` dance. The controller's
//!   chords and touch mouse synthesize input to the foreground window,
//!   so a stolen focus would otherwise send game input into a terminal.
//!
//! Deliberate alt-tab fights the guard; that is what the second chord
//! press (unpin) is for, and a minimized game is left alone. The pin
//! releases itself when the window closes.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use crate::config::Settings;
use crate::ffi::*;
use crate::logln;

const HWND_TOPMOST: isize = -1;
const HWND_NOTOPMOST: isize = -2;
const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOACTIVATE: u32 = 0x0010;
const GWL_EXSTYLE: i32 = -20;
const WS_EX_TOPMOST: isize = 0x0008_0000;

/// The pinned window handle and its title for the logs.
static PIN: Mutex<Option<(isize, String)>> = Mutex::new(None);

fn set_topmost(hwnd: isize, top: bool) {
    // SAFETY: plain calls with the recorded window handle.
    unsafe {
        SetWindowPos(
            hwnd,
            if top { HWND_TOPMOST } else { HWND_NOTOPMOST },
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

fn window_title(hwnd: isize) -> String {
    let mut buf = [0u16; 128];
    // SAFETY: the buffer and its bounds are passed to the call.
    let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// Pin the foreground window, or unpin it when it is already the
/// pinned one. Returns the log line (the caller logs it).
pub fn toggle() -> String {
    let mut pin = PIN.lock().unwrap();
    if let Some((hwnd, title)) = pin.take() {
        set_topmost(hwnd, false);
        return format!("[daemon] unpinned: {title}");
    }
    // SAFETY: plain calls.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd == 0 {
        return String::from("[daemon] pin: no foreground window");
    }
    let title = window_title(hwnd);
    set_topmost(hwnd, true);
    *pin = Some((hwnd, title.clone()));
    format!("[daemon] pinned (always on top): {title}")
}

/// Re-foregrounds `hwnd` past the foreground lock: Windows refuses
/// `SetForegroundWindow` from a background process, so the current
/// foreground thread is briefly attached to ours.
fn force_foreground(hwnd: isize) {
    // SAFETY: the documented AttachThreadInput dance; every attach is
    // undone before returning.
    unsafe {
        let me = GetCurrentThreadId();
        let fg = GetForegroundWindow();
        let fg_thread = if fg == 0 {
            0
        } else {
            GetWindowThreadProcessId(fg, std::ptr::null_mut())
        };
        let target_thread = GetWindowThreadProcessId(hwnd, std::ptr::null_mut());
        if fg_thread != 0 {
            AttachThreadInput(fg_thread, me, 1);
        }
        AttachThreadInput(target_thread, me, 1);
        SetForegroundWindow(hwnd);
        AttachThreadInput(target_thread, me, 0);
        if fg_thread != 0 {
            AttachThreadInput(fg_thread, me, 0);
        }
    }
}

/// The pin watcher: once a second, restore the top-most style the game
/// dropped, take the foreground back from pop-ups, and release the pin
/// when the window closes. `focus_guard` is re-read from the config
/// file every tick, so the knob applies live like the rest.
pub fn spawn_watcher(cfg_path: &Path) {
    let cfg_path = cfg_path.to_owned();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(1));
        let pin = PIN.lock().unwrap().clone();
        let Some((hwnd, title)) = pin else {
            continue;
        };
        // SAFETY: plain calls on the recorded handle.
        let alive = unsafe { IsWindow(hwnd) != 0 && IsWindowVisible(hwnd) != 0 };
        if !alive {
            PIN.lock().unwrap().take();
            logln(&format!("[daemon] pin released: {title} (window gone)"));
            continue;
        }
        // SAFETY: plain calls on the recorded handle.
        let topmost = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_TOPMOST != 0 };
        if !topmost {
            set_topmost(hwnd, true);
        }
        let guard = Settings::load_or_default(&cfg_path).daemon.focus_guard;
        if !guard {
            continue;
        }
        // A minimized game stays minimized: the user chose to leave it.
        // SAFETY: plain calls.
        let interrupted = unsafe {
            GetForegroundWindow() != hwnd && IsIconic(hwnd) == 0
        };
        if interrupted {
            force_foreground(hwnd);
        }
    });
}
