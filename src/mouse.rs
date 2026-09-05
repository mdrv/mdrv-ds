//! Touchpad-to-cursor mapping via SendInput (absolute, virtual desktop).

use std::ffi::c_void;

const MOUSEEVENTF_MOVE: u32 = 0x0000_0001;
const MOUSEEVENTF_ABSOLUTE: u32 = 0x0000_8000;
const MOUSEEVENTF_VIRTUALDESK: u32 = 0x0000_4000;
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
