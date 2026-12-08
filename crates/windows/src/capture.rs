//! PS5-style Share-button screenshot: the daemon captures the whole
//! virtual desktop itself (GDI `BitBlt` into a top-down DIB, encoded to
//! PNG by gdiplus — no external screenshot tool, no region UI), saves
//! it under the Pictures\Screenshots folder, plays a synthesized camera
//! shutter click (winmm `PlaySoundW`, default output device) and hands
//! the result to the pipe layer so the GUI can show the PS5-style
//! corner card.
//!
//! Everything runs on a side thread (see the `Action::Capture` wiring in
//! the daemon): BitBlt with CAPTUREBLT can block for a frame or two and
//! the HID read loop must never stall behind it.

use std::path::{Path, PathBuf};

// ------------------------------------------------------------------ GDI

const SRCCOPY: u32 = 0x00CC_0020;
const CAPTUREBLT: u32 = 0x4000_0000;
const SM_XVIRTUALSCREEN: i32 = 76;
const SM_YVIRTUALSCREEN: i32 = 77;
const SM_CXVIRTUALSCREEN: i32 = 78;
const SM_CYVIRTUALSCREEN: i32 = 79;

#[repr(C)]
#[derive(Default)]
struct BitMapInfoHeader {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32, // negative = top-down rows
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32, // 0 = BI_RGB
    bi_size_image: u32,
    bi_x_ppm: i32,
    bi_y_ppm: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

#[repr(C)]
struct BitMapInfo {
    bmi_header: BitMapInfoHeader,
    bmi_colors: [u32; 1], // unused for 32bpp BI_RGB
}

#[link(name = "user32")]
extern "system" {
    fn GetDC(hwnd: isize) -> isize;
    fn ReleaseDC(hwnd: isize, hdc: isize) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(hdc: isize) -> isize;
    fn DeleteDC(hdc: isize) -> i32;
    fn SelectObject(hdc: isize, obj: isize) -> isize;
    fn DeleteObject(obj: isize) -> i32;
    fn BitBlt(
        dst: isize,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        src: isize,
        sx: i32,
        sy: i32,
        rop: u32,
    ) -> i32;
    fn CreateDIBSection(
        hdc: isize,
        bmi: *const BitMapInfo,
        usage: u32,
        bits: *mut *mut u8,
        section: isize,
        offset: u32,
    ) -> isize;
}

// --------------------------------------------------------------- gdiplus

const PNG_ENCODER_CLSID: Guid = Guid {
    d0: 0x557C_F406,
    d1: 0x1A04,
    d2: 0x11D3,
    d3: [0x9A, 0x73, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E],
};

#[repr(C)]
struct Guid {
    d0: u32,
    d1: u16,
    d2: u16,
    d3: [u8; 8],
}

#[repr(C)]
struct GdiplusStartupInput {
    version: u32, // 1
    debug_callback: usize,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

#[link(name = "gdiplus")]
extern "system" {
    fn GdiplusStartup(
        token: *mut usize,
        input: *const GdiplusStartupInput,
        output: *mut usize,
    ) -> i32;
    fn GdiplusShutdown(token: usize);
    fn GdipCreateBitmapFromHBITMAP(hbm: isize, hpal: isize, image: *mut usize) -> i32;
    fn GdipSaveImageToFile(
        image: usize,
        filename: *const u16,
        clsid: *const Guid,
        params: *const usize,
    ) -> i32;
    fn GdipDisposeImage(image: usize) -> i32;
}

#[repr(C)]
#[derive(Default)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetLocalTime(t: *mut SystemTime);
}

/// `2026-11-26_19-04-12.png` style name, PS5 media-gallery ordering.
fn shot_name() -> String {
    let mut t = SystemTime::default();
    unsafe { GetLocalTime(&mut t) };
    format!(
        "{:04}-{:02}-{:02}_{:02}-{:02}-{:02}.png",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

/// Default save folder: Pictures\Screenshots (same place Win+PrtScn
/// drops full-screen shots). Created on demand.
fn default_dir() -> PathBuf {
    let base = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Pictures").join("Screenshots")
}

/// Captures the whole virtual desktop (all monitors) to `dir/<ts>.png`
/// via GDI + gdiplus. Returns the saved path, or a human-readable error
/// for the status/log surfaces.
pub fn capture_to(dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
    let path = dir.join(shot_name());
    let wide = crate::ffi::wide0(&path.to_string_lossy());

    let x = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let y = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let w = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
    let h = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };
    if w <= 0 || h <= 0 {
        return Err("virtual screen metrics failed".into());
    }

    unsafe {
        let screen = GetDC(0);
        if screen == 0 {
            return Err("GetDC(0) failed".into());
        }
        let mem = CreateCompatibleDC(screen);
        let bmi = BitMapInfo {
            bmi_header: BitMapInfoHeader {
                bi_size: std::mem::size_of::<BitMapInfoHeader>() as u32,
                bi_width: w,
                bi_height: -h, // top-down: PNG rows come out right side up
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: 0,
                ..Default::default()
            },
            bmi_colors: [0; 1],
        };
        let mut bits: *mut u8 = std::ptr::null_mut();
        let hbmp = CreateDIBSection(mem, &bmi, 0, &mut bits, 0, 0);
        let mut ok = hbmp != 0;
        let old = if ok { SelectObject(mem, hbmp) } else { 0 };
        ok = ok && BitBlt(mem, 0, 0, w, h, screen, x, y, SRCCOPY | CAPTUREBLT) != 0;

        let mut saved: Result<PathBuf, String> = Err("BitBlt failed".into());
        if ok {
            let mut token: usize = 0;
            let input = GdiplusStartupInput {
                version: 1,
                debug_callback: 0,
                suppress_background_thread: 0,
                suppress_external_codecs: 0,
            };
            if GdiplusStartup(&mut token, &input, std::ptr::null_mut()) == 0 {
                let mut image: usize = 0;
                if GdipCreateBitmapFromHBITMAP(hbmp, 0, &mut image) == 0 {
                    if GdipSaveImageToFile(
                        image,
                        wide.as_ptr(),
                        &PNG_ENCODER_CLSID,
                        std::ptr::null(),
                    ) == 0
                    {
                        saved = Ok(path);
                    } else {
                        saved = Err(format!("GdipSaveImageToFile failed: {}", path.display()));
                    }
                    GdipDisposeImage(image);
                } else {
                    saved = Err("GdipCreateBitmapFromHBITMAP failed".into());
                }
                GdiplusShutdown(token);
            } else {
                saved = Err("GdiplusStartup failed".into());
            }
        }
        if old != 0 {
            SelectObject(mem, old);
        }
        if hbmp != 0 {
            DeleteObject(hbmp);
        }
        if mem != 0 {
            DeleteDC(mem);
        }
        ReleaseDC(0, screen);
        saved
    }
}

// ---------------------------------------------------------------- sound

const SAMPLE_RATE: u32 = 44_100;
const SND_ASYNC: u32 = 0x0001;
const SND_NODEFAULT: u32 = 0x0002;
const SND_FILENAME: u32 = 0x0002_0000;

#[link(name = "winmm")]
extern "system" {
    fn PlaySoundW(sound: *const u16, module: isize, flags: u32) -> i32;
}

/// One "clack": 25 ms of noise burst with an exponential decay plus a
/// low thump, like a mirror slamming home. Deterministic LCG so the wav
/// bytes are stable across runs.
fn click(out: &mut Vec<i16>, gain: f32) {
    let n = (SAMPLE_RATE as f32 * 0.025) as usize;
    let mut seed: u32 = 0x1234_5678;
    for i in 0..n {
        let t = i as f32 / SAMPLE_RATE as f32;
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = ((seed >> 16) as f32 / 32_768.0 - 1.0) * (-t * 140.0).exp();
        let thump = (t * 2.0 * std::f32::consts::PI * 170.0).sin() * (-t * 90.0).exp();
        let s = (noise * 0.75 + thump * 0.6) * gain * 32_000.0;
        out.push(s.clamp(-32_000.0, 32_000.0) as i16);
    }
}

/// Writes the synthesized two-click shutter wav (overwrites each shot —
/// a few KB, deterministic). Returns the path.
fn shutter_wav() -> Result<PathBuf, String> {
    let mut pcm: Vec<i16> = Vec::new();
    click(&mut pcm, 1.0);
    let gap = (SAMPLE_RATE as f32 * 0.09) as usize;
    pcm.extend(std::iter::repeat(0i16).take(gap));
    click(&mut pcm, 0.7);

    let dir = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("mdrv-ds");
    std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
    let path = dir.join("shutter.wav");

    let data_len = (pcm.len() * 2) as u32;
    let mut wav: Vec<u8> = Vec::with_capacity(data_len as usize + 44);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for s in &pcm {
        wav.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(&path, &wav).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(path)
}

/// Plays the shutter click on the default output device (never blocks
/// meaningfully — SND_ASYNC). `custom` overrides the synthesized click.
pub fn play_shutter(custom: Option<&Path>) -> Result<(), String> {
    let path = match custom {
        Some(p) => {
            if !p.exists() {
                return Err(format!("sound_file not found: {}", p.display()));
            }
            p.to_owned()
        }
        None => shutter_wav()?,
    };
    let wide = crate::ffi::wide0(&path.to_string_lossy());
    unsafe {
        PlaySoundW(wide.as_ptr(), 0, SND_FILENAME | SND_ASYNC | SND_NODEFAULT);
    }
    Ok(())
}

/// The full PS5-Share pipeline: capture -> sound. Returns `(path, err)`
/// — exactly one side is non-empty, ready for the status surface.
pub fn run_shot(dir: Option<&Path>, sound: bool, sound_file: Option<&Path>) -> (String, String) {
    let fallback;
    let dir = match dir {
        Some(d) => d,
        None => {
            fallback = default_dir();
            &fallback
        }
    };
    match capture_to(dir) {
        Ok(path) => {
            if sound {
                if let Err(e) = play_shutter(sound_file) {
                    crate::logln(&format!("[daemon] shot saved, sound failed: {e}"));
                }
            }
            (path.to_string_lossy().into_owned(), String::new())
        }
        Err(e) => (String::new(), e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shot_name_is_sortable_timestamp() {
        let n = shot_name();
        let b = n.as_bytes();
        assert_eq!(n.len(), 23, "{n}");
        assert_eq!(b[4], b'-');
        assert_eq!(b[7], b'-');
        assert_eq!(b[10], b'_');
        assert!(n.ends_with(".png"));
    }

    #[test]
    fn shutter_wav_is_valid_16bit_mono_pcm() {
        let path = shutter_wav().expect("write wav");
        let b = std::fs::read(&path).expect("read wav");
        assert_eq!(&b[0..4], b"RIFF");
        assert_eq!(&b[8..12], b"WAVE");
        assert_eq!(&b[36..40], b"data");
        let data_len = u32::from_le_bytes(b[40..44].try_into().unwrap()) as usize;
        assert_eq!(b.len(), 44 + data_len);
        assert_eq!(data_len % 2, 0, "16-bit samples");
        // Audible: peak sample should not be tiny.
        let peak = b[44..]
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes(c.try_into().unwrap()))
            .map(i16::abs)
            .max()
            .unwrap();
        assert!(peak > 8_000, "peak {peak}");
    }

    #[test]
    fn default_dir_is_pictures_screenshots() {
        let d = default_dir();
        assert!(d.ends_with("Pictures\\Screenshots"), "{}", d.display());
    }
}
