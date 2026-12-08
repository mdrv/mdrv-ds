use crate::ffi::*;
use std::ffi::c_void;
use std::path::Path;

pub const VENDOR_ID_SONY: &str = "vid_054c";
pub const PRODUCT_DUALSENSE: &str = "pid_0ce6";
pub const USAGE_PAGE_GENERIC_DESKTOP: u16 = 0x01;
pub const USAGE_GAMEPAD: u16 = 0x05;

#[derive(Debug, Clone)]
pub struct PadInfo {
    pub path: String,
    pub usage_page: u16,
    pub usage: u16,
    pub input_report_len: u16,
    pub output_report_len: u16,
    pub feature_report_len: u16,
}

/// VID/PID match on an ALREADY-lowercased path (USB `vid_054c&pid_0ce6`
/// and BTHENUM `vid&0002054c_pid&0ce6` forms).
pub fn lower_matches(l: &str) -> bool {
    (l.contains("vid_054c") || l.contains("vid&0002054c"))
        && (l.contains("pid_0ce6") || l.contains("pid&0ce6"))
}

pub fn path_matches_dualsense(s: &str) -> bool {
    lower_matches(&s.to_ascii_lowercase())
}

/// Every present DualSense HID gamepad-collection interface (USB and BT).
pub fn find_pads() -> Vec<PadInfo> {
    let trace = std::env::var("MDRV_PAD_DEBUG").as_deref() == Ok("1");
    let mut out = Vec::new();
    unsafe {
        let set = SetupDiGetClassDevsW(
            &GUID_DEVINTERFACE_HID,
            std::ptr::null(),
            0,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        );
        if trace {
            eprintln!("pad: SetupDiGetClassDevsW -> {set:#x}");
        }
        if set == 0 || set == -1 {
            return out;
        }
        let mut index = 0u32;
        loop {
            let mut did = SpDeviceInterfaceData::new();
            if SetupDiEnumDeviceInterfaces(
                set,
                std::ptr::null(),
                &GUID_DEVINTERFACE_HID,
                index,
                &mut did,
            ) == 0
            {
                if trace {
                    eprintln!("pad: enum stopped at index {index}, err={}", GetLastError());
                }
                break;
            }
            index += 1;
            let Some(path) = interface_path(set, &did) else {
                if trace {
                    eprintln!("pad: index {} path extraction failed", index - 1);
                }
                continue;
            };
            if trace {
                eprintln!("pad: iface {path}");
            }
            if !path_matches_dualsense(&path) {
                continue;
            }
            let Some(caps) = probe_caps(&path) else {
                if trace {
                    eprintln!("pad: caps probe failed for {path}");
                }
                continue;
            };
            if trace {
                eprintln!(
                    "pad: caps page={:#x} usage={:#x} in={} out={} feat={}",
                    caps.usage_page,
                    caps.usage,
                    caps.input_report_byte_length,
                    caps.output_report_byte_length,
                    caps.feature_report_byte_length
                );
            }
            if caps.usage_page == USAGE_PAGE_GENERIC_DESKTOP && caps.usage == USAGE_GAMEPAD {
                out.push(PadInfo {
                    path,
                    usage_page: caps.usage_page,
                    usage: caps.usage,
                    input_report_len: caps.input_report_byte_length,
                    output_report_len: caps.output_report_byte_length,
                    feature_report_len: caps.feature_report_byte_length,
                });
            }
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

unsafe fn interface_path(set: isize, did: &SpDeviceInterfaceData) -> Option<String> {
    let mut required = 0u32;
    let mut buf: Vec<u8>;
    if SetupDiGetDeviceInterfaceDetailW(
        set,
        did,
        std::ptr::null_mut(),
        0,
        &mut required,
        std::ptr::null_mut(),
    ) == 0
    {
        if GetLastError() != ERROR_INSUFFICIENT_BUFFER || required == 0 {
            return None;
        }
        buf = vec![0u8; required as usize];
    } else {
        return None;
    }
    let detail = buf.as_mut_ptr() as *mut SpDeviceInterfaceDetailData;
    (*detail).cb_size = std::mem::size_of::<SpDeviceInterfaceDetailData>() as u32;
    if SetupDiGetDeviceInterfaceDetailW(
        set,
        did,
        detail,
        buf.len() as u32,
        &mut required,
        std::ptr::null_mut(),
    ) == 0
    {
        return None;
    }
    let wide_start = buf.as_ptr().add(4) as *const u16;
    let len = wide_len(wide_start);
    let wide = std::slice::from_raw_parts(wide_start, len);
    Some(String::from_utf16_lossy(wide))
}

unsafe fn probe_caps(path: &str) -> Option<HidpCaps> {
    let wide = wide0(path);
    let mut handle = CreateFileW(
        wide.as_ptr(),
        GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        std::ptr::null_mut(),
        OPEN_EXISTING,
        0,
        std::ptr::null_mut(),
    );
    if handle == -1 {
        handle = CreateFileW(
            wide.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
    }
    if handle == -1 {
        return None;
    }
    let mut preparsed: *mut c_void = std::ptr::null_mut();
    if HidD_GetPreparsedData(handle, &mut preparsed as *mut *mut c_void) == 0 || preparsed.is_null()
    {
        CloseHandle(handle);
        return None;
    }
    let mut caps = HidpCaps::default();
    let status = HidP_GetCaps(preparsed, &mut caps);
    HidD_FreePreparsedData(preparsed);
    CloseHandle(handle);
    if status == HIDP_STATUS_SUCCESS {
        Some(caps)
    } else {
        None
    }
}

/// Idle keep-alive: a periodic zero-flag output report (mirroring the
/// Linux proxy's zero-flag 0x31 keep-alive). Without host output traffic
/// a cabled DualSense powers down and stops streaming input reports.
/// Transport-aware: USB writes a 48 B 0x02; BT writes a 78 B 0x31 with a
/// cycling sequence nibble. Buffers are zero-padded to the collection's
/// OutputReportByteLength (547 over BT — hidclass requires it).
pub fn spawn_keepalive(device_path: &str) {
    spawn_keepalive_opt(device_path, true);
}

pub fn spawn_keepalive_opt(device_path: &str, _enable: bool) {
    let path = device_path.to_string();
    std::thread::spawn(move || {
        let is_usb = path.to_ascii_lowercase().contains("&mi_");
        let mut seq: u8 = 0;
        // One persistent handle; reopen only when a write fails. Reports
        // are valid shapes with correct CRC (BT) — a CRC-less 0x31 upsets
        // the pad and disrupts its input stream.
        loop {
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
            {
                loop {
                    // EXACT report length only: padded writes transmit
                    // oversized reports over BT and desync the pad's HID
                    // parser (ghost input frames until power-cycle).
                    let buf: Vec<u8> = if is_usb {
                        let mut r = vec![0u8; 48];
                        r[0] = 0x02;
                        r
                    } else {
                        let mut r = vec![0u8; 78];
                        r[0] = 0x31;
                        r[1] = seq << 4;
                        r[2] = 0x10;
                        let crc = crate::bt::crc32_seed(0xA2, &r[..74]);
                        r[74..78].copy_from_slice(&crc.to_le_bytes());
                        seq = (seq + 1) & 0x0F;
                        r
                    };
                    match std::io::Write::write(&mut f, &buf) {
                        Ok(_) => {}
                        Err(_) => break,
                    }
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
            }
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    });
}

/// Locate the FF16 install dir: fixed candidates first, then the
/// uninstall registry (reg.exe probe for the InstallLocation value).
pub fn discover_game_dir() -> Option<std::path::PathBuf> {
    const CANDIDATES: &[&str] = &[r"C:\Games\FINAL FANTASY XVI"];
    for c in CANDIDATES {
        let p = Path::new(c);
        if p.join("ffxvi.exe").exists() {
            return Some(p.to_path_buf());
        }
    }
    if let Ok(reg) = std::process::Command::new("reg")
        .args([
            "query",
            r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
            "/s",
            "/f",
            "FINAL FANTASY XVI",
            "/d",
        ])
        .output()
    {
        let text = String::from_utf8_lossy(&reg.stdout);
        for line in text.lines() {
            if line.to_ascii_lowercase().contains("installlocation") {
                if let Some(v) = line.split("REG_SZ").nth(1) {
                    let dir = std::path::PathBuf::from(v.trim());
                    if dir.join("ffxvi.exe").exists() {
                        return Some(dir);
                    }
                }
            }
        }
    }
    None
}
