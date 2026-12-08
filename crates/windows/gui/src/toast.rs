//! Native PS5-style shot toast. A small Win32 layered window at the
//! top-center of the primary screen: topmost, click-through, never
//! activated, absent from the taskbar, rounded corners, held ~2.2 s and
//! faded out over the last ~0.5 s. Plain GDI on its own thread, so the
//! GUI only fires `show()` and moves on - no dependence on the window
//! framework's own window machinery.

#![allow(non_snake_case)]

use std::cell::RefCell;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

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
const DT_CENTER: u32 = 0x1;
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

// ------------------------------------------------------------ toast card

/// What one toast draws. Kept in a thread-local so the window procedure
/// can paint it on every WM_PAINT without globals.
struct Card {
    title: Vec<u16>,
    title_color: u32,
    sub: Vec<u16>,
    w: i32,
    h: i32,
    r: i32,
    scale: i32,
}

thread_local! {
    static CARD: RefCell<Option<Card>> = const { RefCell::new(None) };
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

/// Paints the card: rounded dark plate, one-pixel border, a bold title
/// line and a gray subtitle, all GDI.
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

            SetTextColor(hdc, card.title_color);
            SelectObject(hdc, bold);
            let mut tr = RECT {
                left: 18 * s,
                top: 10 * s,
                right: w - 18 * s,
                bottom: 38 * s,
            };
            DrawTextW(
                hdc,
                card.title.as_ptr(),
                -1,
                &mut tr,
                DT_CENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );

            SetTextColor(hdc, rgb(148, 148, 158));
            SelectObject(hdc, plain);
            let mut sr = RECT {
                left: 18 * s,
                top: 40 * s,
                right: w - 18 * s,
                bottom: hh - 10 * s,
            };
            DrawTextW(
                hdc,
                card.sub.as_ptr(),
                -1,
                &mut sr,
                DT_CENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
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
        let class = wide("mdrvDsToast");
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

/// Shows the toast on its own thread and returns immediately. `title`
/// is "Screenshot saved"/"Screenshot failed"; `sub` the file name or
/// error; `alpha0` the opacity it holds throughout (0-255; the PS5-y
/// default is 128 = 50%); `pos` a "top|bottom left|center|right" pair
/// like "top-left" (junk falls back to it).
pub fn show(ok: bool, sub: String, alpha0: u8, pos: String) {
    let title = if ok {
        "Screenshot saved"
    } else {
        "Screenshot failed"
    }
    .to_owned();
    std::thread::spawn(move || run(&title, &sub, ok, alpha0, &pos));
}

fn run(title: &str, sub: &str, ok: bool, alpha0: u8, pos: &str) {
    unsafe {
        register_class();
        let scale = (GetDpiForSystem() as i32).max(96) / 96;
        let w = 300 * scale;
        let h = 80 * scale;
        let r = 12 * scale;
        let screen_w = GetSystemMetrics(0); // SM_CXSCREEN
        let screen_h = GetSystemMetrics(1); // SM_CYSCREEN
        let margin = 48 * scale;
        // "top|bottom left|center|right" with '-' or ' ' between the
        // words; anything unrecognized keeps the PS5-ish top-left.
        let p = pos.to_ascii_lowercase();
        let bottom = p.contains("bottom");
        let right = p.contains("right");
        let center = p.contains("center");
        let x = if right {
            screen_w - w - margin
        } else if center {
            (screen_w - w) / 2
        } else {
            margin
        };
        let y = if bottom {
            screen_h - h - margin
        } else {
            margin
        };

        CARD.with(|c| {
            *c.borrow_mut() = Some(Card {
                title: wide(title),
                title_color: if ok {
                    rgb(235, 235, 240)
                } else {
                    rgb(235, 95, 95)
                },
                sub: wide(sub),
                w,
                h,
                r,
                scale,
            });
        });

        let class = wide("mdrvDsToast");
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE,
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
        SetLayeredWindowAttributes(hwnd, 0, alpha0, LWA_ALPHA);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        // Hold at alpha0 for ~2.2 s, fade out to nothing over the last
        // 500 ms; pump messages so WM_PAINT lands.
        let started = Instant::now();
        let mut alpha = alpha0;
        loop {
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
            let held = started.elapsed();
            if held >= Duration::from_millis(2700) || (msg.message == WM_DESTROY) {
                break;
            }
            let want = if held >= Duration::from_millis(2200) {
                // Out: alpha0 -> 0 over 500 ms.
                let t = (held.as_millis() - 2200).min(500);
                (alpha0 as u32 * (500 - t) as u32 / 500) as u8
            } else {
                alpha0
            };
            if want != alpha {
                alpha = want;
                SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA);
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        DestroyWindow(hwnd);
    }
}
