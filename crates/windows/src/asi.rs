use crate::buttons::{self, Btn};
use crate::chords;
use crate::config::{self, Settings};
use crate::deadzone;
use crate::ffi;
use crate::jack;
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::slice;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

const DLL_PROCESS_ATTACH: u32 = 1;
const HANDLE_SLOTS: usize = 8;

static PAD_HANDLES: [AtomicIsize; HANDLE_SLOTS] = {
    const ZERO: AtomicIsize = AtomicIsize::new(0);
    [ZERO; HANDLE_SLOTS]
};

static ORIG: OnceLock<OrigFns> = OnceLock::new();
static SETTINGS: OnceLock<Settings> = OnceLock::new();
static ENGINE: OnceLock<Mutex<chords::Engine>> = OnceLock::new();
static PENDING: OnceLock<Mutex<HashMap<usize, usize>>> = OnceLock::new();
static JACK: OnceLock<Mutex<jack::JackLatch>> = OnceLock::new();
static JACK_LATCHED: AtomicBool = AtomicBool::new(false);
static TRANSFORM_COUNT: AtomicU64 = AtomicU64::new(0);
static DIAG: AtomicU64 = AtomicU64::new(0);

#[allow(non_snake_case)]
struct OrigFns {
    CreateFileW: unsafe extern "system" fn(
        *const u16,
        u32,
        u32,
        *mut c_void,
        u32,
        u32,
        *mut c_void,
    ) -> isize,
    CreateFileA:
        unsafe extern "system" fn(*const u8, u32, u32, *mut c_void, u32, u32, *mut c_void) -> isize,
    ReadFile: unsafe extern "system" fn(isize, *mut c_void, u32, *mut u32, *mut c_void) -> i32,
    WriteFile: unsafe extern "system" fn(isize, *const c_void, u32, *mut u32, *mut c_void) -> i32,
    GetOverlappedResult: unsafe extern "system" fn(isize, *mut c_void, *mut u32, i32) -> i32,
    GetOverlappedResultEx: unsafe extern "system" fn(isize, *mut c_void, *mut u32, u32, i32) -> i32,
    CloseHandle: unsafe extern "system" fn(isize) -> i32,
    HidD_GetInputReport: unsafe extern "system" fn(isize, *mut c_void, u32) -> i32,
    NtReadFile: unsafe extern "system" fn(
        isize,
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
        u32,
        *mut c_void,
        *mut c_void,
    ) -> i32,
}

type CreateFileW_t =
    unsafe extern "system" fn(*const u16, u32, u32, *mut c_void, u32, u32, *mut c_void) -> isize;
type CreateFileA_t =
    unsafe extern "system" fn(*const u8, u32, u32, *mut c_void, u32, u32, *mut c_void) -> isize;
type ReadFile_t = unsafe extern "system" fn(isize, *mut c_void, u32, *mut u32, *mut c_void) -> i32;
type WriteFile_t =
    unsafe extern "system" fn(isize, *const c_void, u32, *mut u32, *mut c_void) -> i32;
type GetOverlappedResult_t = unsafe extern "system" fn(isize, *mut c_void, *mut u32, i32) -> i32;
type GetOverlappedResultEx_t =
    unsafe extern "system" fn(isize, *mut c_void, *mut u32, u32, i32) -> i32;
type CloseHandle_t = unsafe extern "system" fn(isize) -> i32;
type HidD_GetInputReport_t = unsafe extern "system" fn(isize, *mut c_void, u32) -> i32;
type NtReadFile_t = unsafe extern "system" fn(
    isize,
    *mut c_void,
    *mut c_void,
    *mut c_void,
    *mut c_void,
    *mut c_void,
    u32,
    *mut c_void,
    *mut c_void,
) -> i32;

/// Entry point used by the ASI loader. Installs the IAT hooks for the
/// DualSense input path; everything else passes through untouched.
#[no_mangle]
#[allow(non_snake_case)]
extern "system" fn DllMain(_module: isize, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        unsafe {
            install();
        }
    }
    1
}

/// Number of input reports transformed through the hooks (diagnostics).
#[no_mangle]
pub extern "system" fn mdrv_ds_transform_count() -> u64 {
    TRANSFORM_COUNT.load(Ordering::Relaxed)
}

/// Install diagnostics: bit0 = originals resolved, bit1 = install ran,
/// bits 8-15 = kernel32 entries patched, bits 16-23 = hid entries patched,
/// bits 24-31 = tracked-handle count seen.
#[no_mangle]
pub extern "system" fn mdrv_ds_diag() -> u64 {
    DIAG.load(Ordering::Relaxed)
}

fn diag_set(bit: u32) {
    DIAG.fetch_or(1u64 << bit, Ordering::Relaxed);
}

fn diag_counts(kernel: u64, hid: u64, tracked: u64) {
    DIAG.store(
        (DIAG.load(Ordering::Relaxed) & 0xFF) | (kernel << 8) | (hid << 16) | (tracked << 24),
        Ordering::Relaxed,
    );
}

unsafe fn install() {
    if ORIG.get().is_some() {
        return;
    }
    let kernel32 = ffi::GetModuleHandleW(ffi::wide0("kernel32.dll").as_ptr());
    let hid = ffi::GetModuleHandleW(ffi::wide0("hid.dll").as_ptr());
    let ntdll = ffi::GetModuleHandleW(ffi::wide0("ntdll.dll").as_ptr());
    if kernel32 == 0 || hid == 0 || ntdll == 0 {
        ffi::debug_str("mdrv-ds: kernel32/hid/ntdll not mapped, bailing");
        return;
    }
    let resolve = |m: isize, n: &[u8]| -> usize { ffi::proc_addr(m, n) };
    let cfw = resolve(kernel32, b"CreateFileW\0");
    let cfa = resolve(kernel32, b"CreateFileA\0");
    let rf = resolve(kernel32, b"ReadFile\0");
    let wf = resolve(kernel32, b"WriteFile\0");
    let gor = resolve(kernel32, b"GetOverlappedResult\0");
    let gorex = resolve(kernel32, b"GetOverlappedResultEx\0");
    let ch = resolve(kernel32, b"CloseHandle\0");
    let hdir = resolve(hid, b"HidD_GetInputReport\0");
    let ntrf = resolve(ntdll, b"NtReadFile\0");
    if cfw == 0 || rf == 0 || wf == 0 || gor == 0 || ch == 0 || hdir == 0 || ntrf == 0 {
        ffi::debug_str("mdrv-ds: could not resolve originals, bailing");
        return;
    }
    diag_set(0);
    let origs = OrigFns {
        CreateFileW: std::mem::transmute::<usize, CreateFileW_t>(cfw),
        CreateFileA: std::mem::transmute::<usize, CreateFileA_t>(if cfa == 0 { cfw } else { cfa }),
        ReadFile: std::mem::transmute::<usize, ReadFile_t>(rf),
        WriteFile: std::mem::transmute::<usize, WriteFile_t>(wf),
        GetOverlappedResult: std::mem::transmute::<usize, GetOverlappedResult_t>(gor),
        GetOverlappedResultEx: std::mem::transmute::<usize, GetOverlappedResultEx_t>(
            if gorex == 0 { gor } else { gorex },
        ),
        CloseHandle: std::mem::transmute::<usize, CloseHandle_t>(ch),
        HidD_GetInputReport: std::mem::transmute::<usize, HidD_GetInputReport_t>(hdir),
        NtReadFile: std::mem::transmute::<usize, NtReadFile_t>(ntrf),
    };
    if ORIG.set(origs).is_err() {
        return;
    }
    let base = ffi::GetModuleHandleW(std::ptr::null());
    let k_want = [
        "CreateFileW",
        "CreateFileA",
        "ReadFile",
        "WriteFile",
        "GetOverlappedResult",
        "GetOverlappedResultEx",
        "CloseHandle",
    ];
    let k_new = [
        hook_create_file_w as usize,
        hook_create_file_a as usize,
        hook_read_file as usize,
        hook_write_file as usize,
        hook_gor as usize,
        hook_gor_ex as usize,
        hook_close_handle as usize,
    ];
    let patched_k = iat_patch(base, "kernel32.dll", &k_want, &k_new, true);
    let h_want = ["HidD_GetInputReport"];
    let h_new = [hook_hidd_get_input_report as usize];
    let patched_h = iat_patch(base, "hid.dll", &h_want, &h_new, false);
    let n_want = ["NtReadFile"];
    let n_new = [hook_nt_read_file as usize];
    let patched_n = iat_patch(base, "ntdll.dll", &n_want, &n_new, false);
    diag_set(1);
    diag_counts(patched_k as u64, patched_h as u64, 0);
    DIAG.fetch_or((patched_n as u64) << 40, Ordering::Relaxed);
    ffi::debug_str(&format!(
        "mdrv-ds: IAT patched kernel32={}/{} hid={}/{} ntdll={}/{}",
        patched_k,
        k_want.len(),
        patched_h,
        h_want.len(),
        patched_n,
        n_want.len()
    ));
}

fn track(handle: isize) {
    if handle == 0 || handle == -1 {
        return;
    }
    for slot in &PAD_HANDLES {
        if slot.load(Ordering::Acquire) == 0
            && slot
                .compare_exchange(0, handle, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            return;
        }
    }
}

fn untrack(handle: isize) {
    for slot in &PAD_HANDLES {
        let _ = slot.compare_exchange(handle, 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

fn is_tracked(handle: isize) -> bool {
    handle != 0
        && handle != -1
        && PAD_HANDLES
            .iter()
            .any(|s| s.load(Ordering::Acquire) == handle)
}

fn pending() -> &'static Mutex<HashMap<usize, usize>> {
    PENDING.get_or_init(|| Mutex::new(HashMap::new()))
}

fn settings() -> &'static Settings {
    if let Some(s) = SETTINGS.get() {
        return s;
    }
    let (path, s) = config::resolve_for_shim(&exe_dir());
    ffi::debug_str(&format!(
        "mdrv-ds: config {} (input enabled={} inner={} outer={} curve={} ps={} chords={})",
        path.display(),
        s.input.enabled,
        s.input.inner_dz,
        s.input.outer_dz,
        s.input.curve,
        if s.ps.swallow() { "swallow" } else { "pass" },
        s.chords.map.len()
    ));
    let _ = SETTINGS.set(s);
    SETTINGS.get().unwrap()
}

fn engine() -> &'static Mutex<chords::Engine> {
    ENGINE.get_or_init(|| Mutex::new(chords::Engine::new(&settings().chords)))
}

fn exe_dir() -> PathBuf {
    let mut buf = [0u16; 1024];
    let n = unsafe { ffi::GetModuleFileNameW(0, buf.as_mut_ptr(), 1024) } as usize;
    let full = String::from_utf16_lossy(&buf[..n]);
    PathBuf::from(full)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default()
}

unsafe fn transform(handle: isize, buf: *mut u8, len: usize) {
    if len == 0 {
        return;
    }
    diag_set(4);
    let s = settings();
    let data = slice::from_raw_parts_mut(buf, len);
    let Some(shape) = buttons::shape_of(data) else {
        return;
    };
    if !buttons::is_input_frame(data, shape) {
        // BT pads interleave ack/uplink frames with input reports; BTHENUM
        // delivers them to readers too. Games parse them as phantom
        // buttons - defuse to a neutral frame (the read cannot be dropped).
        buttons::neutralize(data, shape);
        TRANSFORM_COUNT.fetch_add(1, Ordering::Relaxed);
        return;
    }
    // Jack-detect feeds the sticky path rewriter (hook_write_file); the
    // daemon independently drives engage/re-assert reports from its own
    // read handle — same input stream, same integrator, so they agree.
    if let Some(high) = jack::detect_bit(data, shape) {
        let mut jl = JACK.get_or_init(|| Mutex::new(jack::JackLatch::default()));
        let mut jl = jl.lock().unwrap();
        if let Some(j) = jl.feed(high, Instant::now()) {
            JACK_LATCHED.store(j, Ordering::Release);
            ffi::debug_str(&format!(
                "mdrv-ds: jack latch -> {j} (sticky path on game outputs)"
            ));
        }
    }
    let mut changed = false;
    {
        let mut eng = engine().lock().unwrap();
        let fired = eng.step(data, shape);
        if !fired.is_empty() {
            ffi::debug_str("mdrv-ds: chord fired (masked from game)");
        }
        let mut ml = eng.mask_buttons(data, shape);
        if s.ps.swallow() && buttons::down(data, shape, Btn::Ps) && !ml.contains(&Btn::Ps) {
            ml.push(Btn::Ps);
        }
        if !ml.is_empty() {
            buttons::mask(data, shape, &ml);
            changed = true;
        }
    }
    if s.input.enabled {
        let dz = deadzone::DzCfg::from(&s.input);
        if deadzone::transform_report(data, &dz) {
            changed = true;
        }
    }
    if changed {
        TRANSFORM_COUNT.fetch_add(1, Ordering::Relaxed);
    }
    let tracked_now = PAD_HANDLES
        .iter()
        .filter(|s| s.load(Ordering::Relaxed) != 0)
        .count() as u64;
    DIAG.fetch_or(tracked_now << 24, Ordering::Relaxed);
    let _ = handle;
}

unsafe extern "system" fn hook_create_file_w(
    file_name: *const u16,
    desired_access: u32,
    share_mode: u32,
    security: *mut c_void,
    creation: u32,
    flags: u32,
    template: *mut c_void,
) -> isize {
    diag_set(2);
    let handle = ((*ORIG.get().unwrap()).CreateFileW)(
        file_name,
        desired_access,
        share_mode,
        security,
        creation,
        flags,
        template,
    );
    if handle > 0 && !file_name.is_null() {
        let wide = slice::from_raw_parts(file_name, ffi::wide_len(file_name));
        if wide_is_dualsense(wide) {
            track(handle);
            ffi::debug_str("mdrv-ds: DualSense handle opened");
        }
    }
    handle
}

unsafe extern "system" fn hook_create_file_a(
    file_name: *const u8,
    desired_access: u32,
    share_mode: u32,
    security: *mut c_void,
    creation: u32,
    flags: u32,
    template: *mut c_void,
) -> isize {
    let handle = ((*ORIG.get().unwrap()).CreateFileA)(
        file_name,
        desired_access,
        share_mode,
        security,
        creation,
        flags,
        template,
    );
    if handle > 0 && !file_name.is_null() {
        let mut len = 0usize;
        while *file_name.add(len) != 0 {
            len += 1;
        }
        let bytes = slice::from_raw_parts(file_name, len);
        if bytes_is_dualsense(bytes) {
            track(handle);
            ffi::debug_str("mdrv-ds: DualSense handle opened (A)");
        }
    }
    handle
}

unsafe extern "system" fn hook_read_file(
    handle: isize,
    buffer: *mut c_void,
    bytes_to_read: u32,
    bytes_read: *mut u32,
    overlapped: *mut c_void,
) -> i32 {
    diag_set(3);
    let ok =
        ((*ORIG.get().unwrap()).ReadFile)(handle, buffer, bytes_to_read, bytes_read, overlapped);
    if is_tracked(handle) {
        if ok != 0 {
            let got = if bytes_read.is_null() { 0 } else { *bytes_read };
            if got > 0 {
                transform(handle, buffer as *mut u8, got as usize);
            } else if !overlapped.is_null() {
                pending()
                    .lock()
                    .unwrap()
                    .insert(overlapped as usize, buffer as usize);
            }
        } else if !overlapped.is_null() && ffi::GetLastError() == ffi::ERROR_IO_PENDING {
            pending()
                .lock()
                .unwrap()
                .insert(overlapped as usize, buffer as usize);
        }
    }
    ok
}

/// Sticky jack path on the game's own USB `0x02` output reports: games
/// hardcode the speaker path (`0x30`), which would fight the physical
/// jack routing every report. The rewrite happens IN PLACE on the game's
/// buffer — the only safe option for overlapped writes (a stack copy
/// would die before completion; the pad never echoes the buffer back, and
/// report buffers are caller-writable by construction). USB only: BT game
/// writes carry a CRC over the payload that a byte patch would break.
unsafe extern "system" fn hook_write_file(
    handle: isize,
    buffer: *const c_void,
    bytes_to_write: u32,
    bytes_written: *mut u32,
    overlapped: *mut c_void,
) -> i32 {
    diag_set(5);
    if is_tracked(handle)
        && !buffer.is_null()
        && bytes_to_write >= 9
        && bytes_to_write <= 64
        && *(buffer as *const u8) == 0x02
    {
        let data = slice::from_raw_parts_mut(buffer as *mut u8, bytes_to_write as usize);
        // Effective route: auto follows the physical jack; forced routes
        // (config [usb] route) override it so the game's hardcoded path
        // never fights the daemon's engage reports.
        let jack_on = match settings().usb.route {
            config::Route::Auto => JACK_LATCHED.load(Ordering::Acquire),
            config::Route::Jack => true,
            config::Route::Speaker => false,
        };
        if jack::sticky_path(data, jack_on) {
            diag_set(6);
            TRANSFORM_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        // Same authority rule for loudness: the game's early init report
        // would pin the AUX amp to max until the user re-adjusts.
        if jack::strip_volume_authority(data) {
            diag_set(7);
            TRANSFORM_COUNT.fetch_add(1, Ordering::Relaxed);
        }
    }
    ((*ORIG.get().unwrap()).WriteFile)(handle, buffer, bytes_to_write, bytes_written, overlapped)
}

unsafe extern "system" fn hook_gor(
    handle: isize,
    overlapped: *mut c_void,
    transferred: *mut u32,
    wait: i32,
) -> i32 {
    let ok = ((*ORIG.get().unwrap()).GetOverlappedResult)(handle, overlapped, transferred, wait);
    gor_transform(handle, overlapped, transferred, ok);
    ok
}

unsafe extern "system" fn hook_gor_ex(
    handle: isize,
    overlapped: *mut c_void,
    transferred: *mut u32,
    timeout_ms: u32,
    alertable: i32,
) -> i32 {
    let ok = ((*ORIG.get().unwrap()).GetOverlappedResultEx)(
        handle,
        overlapped,
        transferred,
        timeout_ms,
        alertable,
    );
    gor_transform(handle, overlapped, transferred, ok);
    ok
}

unsafe fn gor_transform(handle: isize, overlapped: *mut c_void, transferred: *mut u32, ok: i32) {
    if ok == 0 || overlapped.is_null() || !is_tracked(handle) {
        return;
    }
    let buf = pending().lock().unwrap().remove(&(overlapped as usize));
    if let Some(buf) = buf {
        let got = if transferred.is_null() {
            0
        } else {
            *transferred
        };
        transform(handle, buf as *mut u8, got as usize);
    }
}

unsafe extern "system" fn hook_close_handle(handle: isize) -> i32 {
    let ok = ((*ORIG.get().unwrap()).CloseHandle)(handle);
    if ok != 0 && is_tracked(handle) {
        untrack(handle);
    }
    ok
}

unsafe extern "system" fn hook_hidd_get_input_report(
    handle: isize,
    buffer: *mut c_void,
    buffer_size: u32,
) -> i32 {
    let ok = ((*ORIG.get().unwrap()).HidD_GetInputReport)(handle, buffer, buffer_size);
    if ok != 0 && is_tracked(handle) {
        transform(handle, buffer as *mut u8, buffer_size as usize);
    }
    ok
}

/// Modern runtimes (Rust std included) read files through ntdll!NtReadFile
/// directly, bypassing kernel32!ReadFile. Sync handles complete in-call:
/// NTSTATUS 0 with IoStatusBlock.Information = bytes read.
unsafe extern "system" fn hook_nt_read_file(
    file_handle: isize,
    event: *mut c_void,
    apc_routine: *mut c_void,
    apc_context: *mut c_void,
    io_status_block: *mut c_void,
    buffer: *mut c_void,
    length: u32,
    byte_offset: *mut c_void,
    key: *mut c_void,
) -> i32 {
    diag_set(5);
    let status = ((*ORIG.get().unwrap()).NtReadFile)(
        file_handle,
        event,
        apc_routine,
        apc_context,
        io_status_block,
        buffer,
        length,
        byte_offset,
        key,
    );
    if status == 0 && is_tracked(file_handle) && !io_status_block.is_null() {
        let info = *((io_status_block as usize + 8) as *const usize);
        if info > 0 {
            transform(file_handle, buffer as *mut u8, info);
        }
    }
    status
}

fn wide_is_dualsense(wide: &[u16]) -> bool {
    let mut buf = String::with_capacity(wide.len());
    for w in wide {
        buf.push(char::from_u32(*w as u32).unwrap_or('\u{FFFD}'));
    }
    crate::pad::lower_matches(&buf.to_ascii_lowercase())
}

fn bytes_is_dualsense(bytes: &[u8]) -> bool {
    crate::pad::lower_matches(&String::from_utf8_lossy(bytes).to_ascii_lowercase())
}

/// Patch the IAT of the module at `base` for one DLL: route every import
/// of `funcs` to `new_addrs` (parallel arrays) and return how many were
/// found and patched. `apiset` additionally accepts api-ms-win-* raw-dylib
/// descriptors (Rust std imports file/io APIs through those).
unsafe fn iat_patch(
    base: isize,
    dll: &str,
    funcs: &[&str],
    new_addrs: &[usize],
    apiset: bool,
) -> usize {
    let base = base as usize;
    if base == 0 {
        return 0;
    }
    let e_lfanew = *((base + 0x3C) as *const i32) as usize;
    let nt = base + e_lfanew;
    // We walk the LOADED image: an RVA maps to memory as base + rva
    // directly (no file-offset translation).
    let rva_to_va = |rva: u32| -> usize { base + rva as usize };
    // PE32+: DataDirectory[0] (exports) sits at optional+112; the IMPORT
    // directory is DataDirectory[1] at optional+120.
    let import_rva = *((nt + 24 + 120) as *const u32) as usize;
    if import_rva == 0 {
        return 0;
    }
    let mut patched = 0usize;
    let mut desc = rva_to_va(import_rva as u32);
    while desc != 0 {
        let oft = *(desc as *const u32) as usize;
        let name_rva = *((desc + 12) as *const u32) as usize;
        let ft = *((desc + 16) as *const u32) as usize;
        if name_rva == 0 {
            break;
        }
        let name = cstr_ascii(rva_to_va(name_rva as u32));
        let name_match = name.eq_ignore_ascii_case(dll)
            || (apiset && name.to_ascii_lowercase().starts_with("api-ms-"));
        if name_match {
            let lookup = if oft != 0 { oft } else { ft };
            let thunk_table = rva_to_va(lookup as u32);
            let iat_table = rva_to_va(ft as u32);
            if thunk_table != 0 && iat_table != 0 {
                let mut i = 0usize;
                loop {
                    let thunk = *((thunk_table + i * 8) as *const u64);
                    if thunk == 0 {
                        break;
                    }
                    if thunk & (1u64 << 63) == 0 {
                        let fname = cstr_ascii(rva_to_va((thunk & 0xFFFF_FFFF) as u32) + 2);
                        if let Some(w) = funcs.iter().position(|f| f.eq_ignore_ascii_case(&fname)) {
                            if patch_addr(iat_table + i * 8, new_addrs[w]) {
                                patched += 1;
                            }
                        }
                    }
                    i += 1;
                }
            }
        }
        desc += 20;
    }
    patched
}

unsafe fn patch_addr(addr: usize, new_value: usize) -> bool {
    let mut old: u32 = 0;
    let ptr = addr as *mut c_void;
    if ffi::VirtualProtect(ptr, 8, ffi::PAGE_READWRITE, &mut old) == 0 {
        return false;
    }
    (addr as *mut usize).write(new_value);
    let mut restore = old;
    ffi::VirtualProtect(ptr, 8, old, &mut restore);
    true
}

unsafe fn cstr_ascii(off: usize) -> String {
    if off == 0 {
        return String::new();
    }
    let mut len = 0usize;
    while *((off + len) as *const u8) != 0 {
        len += 1;
    }
    String::from_utf8_lossy(slice::from_raw_parts(off as *const u8, len)).into_owned()
}
