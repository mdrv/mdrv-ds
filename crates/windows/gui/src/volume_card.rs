//! Native volume card: a small Win32 layered window with a speaker icon
//! and the master-volume percent, shown at the configured toast corner.
//! One persistent worker thread owns the window: it appears on the
//! first change, repaints on every change while the volume is being
//! stepped (hold-repeat), hides ~1.2 s after the last change with a
//! short fade. Icons are System UIcons (Corey Ginnivan, Unlicense =
//! CC0-equivalent), rasterized with resvg and alpha-composited over the
//! plate color in software, so plain GDI suffices.

#![allow(non_snake_case)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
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
const DT_LEFT: u32 = 0x0;
const DT_CENTER: u32 = 0x1;
const DT_SINGLELINE: u32 = 0x20;
const DT_NOPREFIX: u32 = 0x800;
const DT_END_ELLIPSIS: u32 = 0x8000;
const DT_VCENTER: u32 = 0x4;
const IDC_ARROW: *const u16 = 32512 as *const u16;
const SRCCOPY: u32 = 0x00CC_0020;
const DIB_RGB_COLORS: u32 = 0;

/// COLORREF is 0x00BBGGRR.
const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// --------------------------------------------------------------- icons
// System UIcons (Unlicense / CC0-equivalent), verbatim from the Iconify
// API. `currentColor` is replaced with a near-white so the stroke shows
// on the dark plate.

const ICON_HIGH: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 21 21\"><path fill=\"none\" stroke=\"#E9E9EE\" stroke-linecap=\"round\" stroke-linejoin=\"round\" d=\"M4.5 7.5h3l5-5v16l-5-5h-3a1 1 0 0 1-1-1v-4a1 1 0 0 1 1-1m10 8q2-1.5 2-5t-2-5m0 3v4\"/></svg>";
const ICON_LOW: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 21 21\"><path fill=\"none\" stroke=\"#E9E9EE\" stroke-linecap=\"round\" stroke-linejoin=\"round\" d=\"M4.5 7.5h3l5-5v16l-5-5h-3a1 1 0 0 1-1-1v-4a1 1 0 0 1 1-1m10 1v4\"/></svg>";
const ICON_MUTED: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 21 21\"><path fill=\"none\" stroke=\"#E9E9EE\" stroke-linecap=\"round\" stroke-linejoin=\"round\" d=\"M3.5 7.5h3l5-5v16l-5-5h-3a1 1 0 0 1-1-1v-4a1 1 0 0 1 1-1m10 1l4 4m-4 0l4-4z\"/></svg>";

/// Rasterizes one icon to premultiplied RGBA8 at `px` square.
fn render_icon(svg: &str, px: u32) -> Option<(Vec<u8>, u32)> {
    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_str(svg, &opt).ok()?;
    let mut pixmap = tiny_skia::Pixmap::new(px, px)?;
    let s = px as f32 / 21.0;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(s, s),
        &mut pixmap.as_mut(),
    );
    Some((pixmap.data().to_vec(), px))
}

/// Composites premultiplied RGBA over the plate color and flips to
/// BGRA (DIB row order, bottom-up handled by a negative height).
fn composite_over_plate(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; data.len()];
    for (i, chunk) in data.chunks_exact(4).enumerate() {
        let (r, g, b, a) = (
            chunk[0] as u32,
            chunk[1] as u32,
            chunk[2] as u32,
            chunk[3] as u32,
        );
        let inv = 255 - a;
        out[i * 4] = (b + 31 * inv / 255) as u8;
        out[i * 4 + 1] = (g + 26 * inv / 255) as u8;
        out[i * 4 + 2] = (r + 26 * inv / 255) as u8;
        out[i * 4 + 3] = 255;
    }
    out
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

#[repr(C)]
struct BITMAPINFOHEADER {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels: i32,
    bi_y_pels: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

#[repr(C)]
struct BITMAPINFO {
    header: BITMAPINFOHEADER,
    colors: [u32; 1],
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
    fn CreateCompatibleDC(h: isize) -> isize;
    fn DeleteDC(h: isize) -> i32;
    fn CreateDIBSection(
        h: isize,
        bmi: *const BITMAPINFO,
        usage: u32,
        bits: *mut *mut u8,
        section: isize,
        offset: u32,
    ) -> isize;
    fn BitBlt(
        dst: isize,
        dx: i32,
        dy: i32,
        w: i32,
        hh: i32,
        src: isize,
        sx: i32,
        sy: i32,
        rop: u32,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> isize;
}

// ------------------------------------------------------------ card state

struct Card {
    pct: u8,
    muted: bool,
    /// BGRA pixels, already composited over the plate color.
    icon: Vec<u8>,
    icon_px: i32,
    w: i32,
    h: i32,
    r: i32,
    scale: i32,
}

thread_local! {
    static CARD: std::cell::RefCell<Option<Card>> = const { std::cell::RefCell::new(None) };
}

static STATE: Mutex<(u8, bool, String)> = Mutex::new((0, false, String::new()));
static TICK: AtomicU64 = AtomicU64::new(0);

/// Shows/refreshes the volume card with the new state. Cheap: stores
/// the values and wakes the worker thread. `pos` uses the shot-toast
/// corner grammar; edits re-place the window on the next change.
pub fn show(pct: u8, muted: bool, pos: String) {
    init();
    *STATE.lock().unwrap() = (pct, muted, pos);
    TICK.fetch_add(1, Ordering::Relaxed);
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

            // Icon: opaque BGRA block composited over the exact plate
            // color, blitted through a memory DIB.
            let px = card.icon_px;
            let mut bits: *mut u8 = std::ptr::null_mut();
            let bmi = BITMAPINFO {
                header: BITMAPINFOHEADER {
                    bi_size: 40,
                    bi_width: px,
                    bi_height: -px, // top-down
                    bi_planes: 1,
                    bi_bit_count: 32,
                    bi_compression: 0, // BI_RGB
                    bi_size_image: 0,
                    bi_x_pels: 0,
                    bi_y_pels: 0,
                    bi_clr_used: 0,
                    bi_clr_important: 0,
                },
                colors: [0],
            };
            let mem = CreateCompatibleDC(hdc);
            let dib = CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0);
            if mem != 0 && dib != 0 && !bits.is_null() {
                std::ptr::copy_nonoverlapping(card.icon.as_ptr(), bits, card.icon.len());
                let old = SelectObject(mem, dib);
                let ix = 14 * s;
                let iy = (hh - px) / 2;
                BitBlt(hdc, ix, iy, px, px, mem, 0, 0, SRCCOPY);
                SelectObject(mem, old);
            }
            if dib != 0 {
                DeleteObject(dib);
            }
            if mem != 0 {
                DeleteDC(mem);
            }

            let bold = CreateFontW(
                -(17 * s),
                0,
                0,
                0,
                600,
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
                -(11 * s),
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
            let pct_txt = wide(&format!("{}%", card.pct));
            let tx = 14 * s + px + 10 * s;
            let mut pr = RECT {
                left: tx,
                top: if card.muted { 6 * s } else { 0 },
                right: w - 10 * s,
                bottom: if card.muted { hh - 16 * s } else { hh },
            };
            DrawTextW(
                hdc,
                pct_txt.as_ptr(),
                -1,
                &mut pr,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );

            if card.muted {
                SetTextColor(hdc, rgb(235, 95, 95));
                SelectObject(hdc, plain);
                let mtxt = wide("Muted");
                let mut mr = RECT {
                    left: tx,
                    top: hh - 18 * s,
                    right: w - 10 * s,
                    bottom: hh - 2 * s,
                };
                DrawTextW(
                    hdc,
                    mtxt.as_ptr(),
                    -1,
                    &mut mr,
                    DT_LEFT | DT_SINGLELINE | DT_NOPREFIX,
                );
            }

            DeleteObject(bold);
            DeleteObject(plain);
        });
        EndPaint(h, &ps);
    }
}

fn register_class() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| unsafe {
        let class = wide("mdrvDsVolume");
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

use std::sync::OnceLock;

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
/// Wakes on TICK, rebuilds the card, shows the window, repaints on each
/// change and fades away ~1.2 s after the last one.
fn worker() {
    register_class();
    unsafe {
        let mut hwnd: isize = 0;
        let (mut w, mut h, mut r, mut scale, mut icon_px) = (0, 0, 0, 1, 0);
        let mut cur_pos = String::new();
        let mut last_tick: u64 = 0;
        let mut last_change = Instant::now();
        let mut alpha: i32 = 0;
        loop {
            let tick = TICK.load(Ordering::Relaxed);
            if tick != last_tick {
                last_tick = tick;
                last_change = Instant::now();
                let (pct, muted, pos) = {
                    let s = STATE.lock().unwrap();
                    (s.0, s.1, s.2.clone())
                };
                // Corner edits re-place the window.
                if hwnd != 0 && pos != cur_pos {
                    DestroyWindow(hwnd);
                    hwnd = 0;
                }
                cur_pos = pos;
                scale = (GetDpiForSystem() as i32).max(96) / 96;
                w = 148 * scale;
                h = 52 * scale;
                r = 10 * scale;
                icon_px = 24 * scale;
                let svg = if muted {
                    ICON_MUTED
                } else if pct >= 50 {
                    ICON_HIGH
                } else {
                    ICON_LOW
                };
                let icon = render_icon(svg, icon_px as u32)
                    .map(|(data, _)| composite_over_plate(&data))
                    .unwrap_or_default();
                CARD.with(|c| {
                    *c.borrow_mut() = Some(Card {
                        pct,
                        muted,
                        icon,
                        icon_px,
                        w,
                        h,
                        r,
                        scale,
                    });
                });
                if hwnd == 0 {
                    let (x, y) = place(w, h, &cur_pos, 24 * scale);
                    let class = wide("mdrvDsVolume");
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
                alpha = 255;
                SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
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
                let want: i32 = if quiet < 1200 {
                    255
                } else {
                    let t = (quiet - 1200).min(300);
                    (255 * (300 - t) / 300) as i32
                };
                if want != alpha {
                    alpha = want;
                    SetLayeredWindowAttributes(hwnd, 0, alpha.max(0) as u8, LWA_ALPHA);
                }
                if quiet >= 1500 {
                    DestroyWindow(hwnd);
                    hwnd = 0;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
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
