//! Native state-change notice: a small Win32 layered window at the
//! configured toast corner, shown for actions whose result is otherwise
//! invisible (a chord toggled the touchpad mouse, pinned a window, started
//! the launcher or sent a DanteTL command). One persistent worker owns the
//! window: a new notice replaces the card and resets the timer, so rapid
//! chords update one popup instead of stacking several.

#![allow(non_snake_case)]

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

// ------------------------------------------------------------- constants

const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_TOPMOST: u32 = 0x8;
const WS_EX_TRANSPARENT: u32 = 0x20;
const WS_EX_TOOLWINDOW: u32 = 0x80;
const WS_EX_LAYERED: u32 = 0x8000_0;
const WS_EX_NOACTIVATE: u32 = 0x800_0000;
const SW_SHOWNOACTIVATE: i32 = 4;
const LWA_ALPHA: u32 = 2;
const PM_REMOVE: u32 = 1;
const WM_PAINT: u32 = 0xF;
const WM_DESTROY: u32 = 0x2;
const PS_SOLID: i32 = 0;
const TRANSPARENT_BK: i32 = 1;
const CLEARTYPE_QUALITY: u32 = 5;
const DEFAULT_CHARSET: u32 = 1;
const DT_LEFT: u32 = 0x0;
const DT_SINGLELINE: u32 = 0x20;
const DT_NOPREFIX: u32 = 0x800;
const DT_END_ELLIPSIS: u32 = 0x8000;
const IDC_ARROW: *const u16 = 32512 as *const u16;

/// COLORREF is 0x00BBGGRR.
const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ------------------------------------------------------------------ FFI

#[repr(C)]
struct WNDCLASSW {
    style: u32,
    lpfnWndProc: WndProc,
    cbClsExtra: i32,
    cbWndExtra: i32,
    hInstance: isize,
    hIcon: isize,
    hCursor: isize,
    hbrBackground: isize,
    lpszMenuName: *const u16,
    lpszClassName: *const u16,
}
type WndProc = unsafe extern "system" fn(isize, u32, usize, isize) -> isize;

#[repr(C)]
struct MSG {
    hwnd: isize,
    message: u32,
    wParam: usize,
    lParam: isize,
    time: u32,
    pt_x: i32,
    pt_y: i32,
}

#[repr(C)]
struct RECT {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct PAINTSTRUCT {
    hdc: isize,
    f_erase: i32,
    rc: RECT,
    f_restore: i32,
    f_inc_update: i32,
    _reserved: [u8; 64],
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassW(w: *const WNDCLASSW) -> u16;
    fn CreateWindowExW(
        ex: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: isize,
        menu: isize,
        inst: isize,
        param: isize,
    ) -> isize;
    fn DefWindowProcW(h: isize, msg: u32, w: usize, l: isize) -> isize;
    fn ShowWindow(h: isize, cmd: i32) -> i32;
    fn DestroyWindow(h: isize) -> i32;
    fn SetLayeredWindowAttributes(h: isize, cr: u32, alpha: u8, flags: u32) -> i32;
    fn SetWindowRgn(h: isize, rgn: isize, redraw: i32) -> i32;
    fn PeekMessageW(m: *mut MSG, h: isize, min: u32, max: u32, remove: u32) -> i32;
    fn TranslateMessage(m: *const MSG) -> i32;
    fn DispatchMessageW(m: *const MSG) -> isize;
    fn GetSystemMetrics(i: i32) -> i32;
    fn GetDpiForSystem() -> u32;
    fn BeginPaint(h: isize, ps: *mut PAINTSTRUCT) -> isize;
    fn EndPaint(h: isize, ps: *const PAINTSTRUCT) -> i32;
    fn LoadCursorW(h: isize, id: *const u16) -> isize;
    fn InvalidateRect(h: isize, r: isize, erase: i32) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateSolidBrush(c: u32) -> isize;
    fn CreatePen(style: i32, width: i32, c: u32) -> isize;
    fn CreateRoundRectRgn(x1: i32, y1: i32, x2: i32, y2: i32, w: i32, h: i32) -> isize;
    fn CreateFontW(
        h: i32,
        w: i32,
        esc: i32,
        orient: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strike: u32,
        charset: u32,
        out_prec: u32,
        clip_prec: u32,
        quality: u32,
        pitch: u32,
        face: *const u16,
    ) -> isize;
    fn SelectObject(h: isize, o: isize) -> isize;
    fn DeleteObject(o: isize) -> i32;
    fn RoundRect(h: isize, x1: i32, y1: i32, x2: i32, y2: i32, w: i32, h: i32) -> i32;
    fn SetBkMode(h: isize, m: i32) -> i32;
    fn SetTextColor(h: isize, c: u32) -> i32;
    fn DrawTextW(h: isize, s: *const u16, n: i32, r: *mut RECT, f: u32) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> isize;
}

// ------------------------------------------------------------ card state

struct Card {
    title: Vec<u16>,
    detail: Vec<u16>,
    accent: u32,
    w: i32,
    h: i32,
    r: i32,
    scale: i32,
}

thread_local! {
    static CARD: std::cell::RefCell<Option<Card>> = const { std::cell::RefCell::new(None) };
}

struct Notice {
    title: String,
    detail: String,
    kind: String,
    alpha0: u8,
    pos: String,
    hold_ms: u32,
}

static STATE: Mutex<Notice> = Mutex::new(Notice {
    title: String::new(),
    detail: String::new(),
    kind: String::new(),
    alpha0: 200,
    pos: String::new(),
    hold_ms: 2400,
});
static TICK: AtomicU64 = AtomicU64::new(0);

/// Shows or replaces the notice card. `kind` is "ok", "warn" or anything
/// else for the neutral accent. `pos` uses the toast corner grammar
/// ("top|bottom left|center|right").
pub fn show(
    title: String,
    detail: String,
    kind: String,
    alpha0: u8,
    pos: String,
    hold_ms: u32,
) {
    init();
    *STATE.lock().unwrap() = Notice {
        title,
        detail,
        kind,
        alpha0: alpha0.max(24),
        pos,
        hold_ms: hold_ms.clamp(600, 10_000),
    };
    TICK.fetch_add(1, Ordering::Relaxed);
}

fn accent_for(kind: &str) -> u32 {
    match kind {
        "ok" => rgb(86, 196, 126),
        "warn" => rgb(235, 95, 95),
        _ => rgb(110, 150, 240),
    }
}

unsafe extern "system" fn wndproc(h: isize, msg: u32, w: usize, l: isize) -> isize {
    unsafe {
        if msg == WM_PAINT {
            paint(h);
            return 0;
        }
        if msg == WM_DESTROY {
            return 0;
        }
        DefWindowProcW(h, msg, w, l)
    }
}

unsafe fn paint(h: isize) {
    unsafe {
        let mut ps = PAINTSTRUCT {
            hdc: 0,
            f_erase: 0,
            rc: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            f_restore: 0,
            f_inc_update: 0,
            _reserved: [0; 64],
        };
        let hdc = BeginPaint(h, &mut ps);
        if hdc == 0 {
            return;
        }
        CARD.with(|c| {
            let guard = c.borrow();
            let Some(card) = guard.as_ref() else { return };
            let (w, hh, r, s) = (card.w, card.h, card.r, card.scale);
            let bg = CreateSolidBrush(rgb(26, 26, 31));
            let pen = CreatePen(PS_SOLID, 1, rgb(62, 62, 72));
            let old_brush = SelectObject(hdc, bg);
            let old_pen = SelectObject(hdc, pen);
            RoundRect(hdc, 0, 0, w + 1, hh + 1, r * 2, r * 2);
            SelectObject(hdc, old_brush);
            SelectObject(hdc, old_pen);
            DeleteObject(bg);
            DeleteObject(pen);

            // Left accent bar: a short rounded pill of the kind's color.
            let accent = CreateSolidBrush(card.accent);
            let old_brush = SelectObject(hdc, accent);
            let old_pen = SelectObject(hdc, CreatePen(PS_SOLID, 1, card.accent));
            RoundRect(hdc, 12 * s, 14 * s, 16 * s, hh - 14 * s, 4 * s, 4 * s);
            SelectObject(hdc, old_brush);
            SelectObject(hdc, old_pen);
            DeleteObject(accent);

            let bold = CreateFontW(
                -(15 * s),
                0,
                0,
                0,
                700,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                0,
                0,
                CLEARTYPE_QUALITY,
                0,
                wide("Segoe UI").as_ptr(),
            );
            let plain = CreateFontW(
                -(12 * s),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                0,
                0,
                CLEARTYPE_QUALITY,
                0,
                wide("Segoe UI").as_ptr(),
            );
            SetBkMode(hdc, TRANSPARENT_BK);

            SetTextColor(hdc, rgb(235, 235, 240));
            SelectObject(hdc, bold);
            let mut tr = RECT {
                left: 26 * s,
                top: 10 * s,
                right: w - 16 * s,
                bottom: 36 * s,
            };
            DrawTextW(
                hdc,
                card.title.as_ptr(),
                -1,
                &mut tr,
                DT_LEFT | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );

            SetTextColor(hdc, rgb(160, 160, 172));
            SelectObject(hdc, plain);
            let mut sr = RECT {
                left: 26 * s,
                top: 36 * s,
                right: w - 16 * s,
                bottom: hh - 10 * s,
            };
            DrawTextW(
                hdc,
                card.detail.as_ptr(),
                -1,
                &mut sr,
                DT_LEFT | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );

            DeleteObject(bold);
            DeleteObject(plain);
        });
        EndPaint(h, &ps);
    }
}

fn register_class() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| unsafe {
        let class = wide("mdrvDsNotice");
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: wndproc,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: GetModuleHandleW(std::ptr::null()),
            hIcon: 0,
            hCursor: LoadCursorW(0, IDC_ARROW),
            hbrBackground: 0,
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassW(&wc);
    });
}

/// Same corner grammar as the shot toast: "top|bottom left|center|right".
fn place(w: i32, h: i32, pos: &str, margin: i32) -> (i32, i32) {
    unsafe {
        let screen_w = GetSystemMetrics(0);
        let screen_h = GetSystemMetrics(1);
        let p = pos.to_ascii_lowercase();
        let x = if p.contains("right") {
            screen_w - w - margin
        } else if p.contains("center") {
            (screen_w - w) / 2
        } else {
            margin
        };
        let y = if p.contains("bottom") {
            screen_h - h - margin
        } else {
            margin
        };
        (x, y)
    }
}

/// Worker: created lazily on the first `show()`, lives for the process.
fn worker() {
    register_class();
    unsafe {
        let mut hwnd: isize = 0;
        let (mut w, mut h, mut r, mut scale) = (0, 0, 0, 1);
        let mut cur_pos = String::new();
        let mut last_tick: u64 = 0;
        let mut last_change = Instant::now();
        let mut alpha: i32 = 0;
        let mut alpha0: i32 = 200;
        let mut hold: u64 = 2400;
        loop {
            let tick = TICK.load(Ordering::Relaxed);
            if tick != last_tick {
                last_tick = tick;
                last_change = Instant::now();
                let (title, detail, kind, a0, pos, hold_ms) = {
                    let s = STATE.lock().unwrap();
                    (
                        s.title.clone(),
                        s.detail.clone(),
                        s.kind.clone(),
                        s.alpha0,
                        s.pos.clone(),
                        s.hold_ms,
                    )
                };
                hold = hold_ms as u64;
                if hwnd != 0 && pos != cur_pos {
                    DestroyWindow(hwnd);
                    hwnd = 0;
                }
                cur_pos = pos;
                scale = (GetDpiForSystem() as i32).max(96) / 96;
                w = 340 * scale;
                h = 76 * scale;
                r = 12 * scale;
                alpha0 = a0 as i32;
                CARD.with(|c| {
                    *c.borrow_mut() = Some(Card {
                        title: wide(&title),
                        detail: wide(&detail),
                        accent: accent_for(&kind),
                        w,
                        h,
                        r,
                        scale,
                    });
                });
                if hwnd == 0 {
                    let (x, y) = place(w, h, &cur_pos, 24 * scale);
                    let class = wide("mdrvDsNotice");
                    hwnd = CreateWindowExW(
                        WS_EX_TOPMOST
                            | WS_EX_TRANSPARENT
                            | WS_EX_TOOLWINDOW
                            | WS_EX_LAYERED
                            | WS_EX_NOACTIVATE,
                        class.as_ptr(),
                        std::ptr::null(),
                        WS_POPUP,
                        x,
                        y,
                        w,
                        h,
                        0,
                        0,
                        GetModuleHandleW(std::ptr::null()),
                        0,
                    );
                    if hwnd == 0 {
                        return;
                    }
                    SetWindowRgn(
                        hwnd,
                        CreateRoundRectRgn(0, 0, w + 1, h + 1, r * 2, r * 2),
                        1,
                    );
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
                InvalidateRect(hwnd, 0, 1);
                alpha = alpha0;
                SetLayeredWindowAttributes(hwnd, 0, alpha as u8, LWA_ALPHA);
            }

            // Pump messages so WM_PAINT lands.
            let mut msg = MSG {
                hwnd: 0,
                message: 0,
                wParam: 0,
                lParam: 0,
                time: 0,
                pt_x: 0,
                pt_y: 0,
            };
            while PeekMessageW(&mut msg, 0, 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            if hwnd != 0 {
                let quiet = last_change.elapsed().as_millis() as u64;
                let want: i32 = if quiet < hold {
                    alpha0
                } else {
                    let t = (quiet - hold).min(400);
                    (alpha0 * (400 - t) as i32 / 400).max(0)
                };
                if want != alpha {
                    alpha = want;
                    SetLayeredWindowAttributes(hwnd, 0, alpha.max(0) as u8, LWA_ALPHA);
                }
                if quiet >= hold + 400 {
                    DestroyWindow(hwnd);
                    hwnd = 0;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

/// Fires up the worker once, then every call just updates the state.
pub fn init() {
    static START: OnceLock<()> = OnceLock::new();
    START.get_or_init(|| {
        std::thread::spawn(worker);
    });
}
