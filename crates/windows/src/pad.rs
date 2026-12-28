use crate::ffi::*;
use std::ffi::c_void;
use std::path::Path;

pub const VENDOR_ID_SONY: &str = "vid_054c";
pub const PRODUCT_DUALSENSE: &str = "pid_0ce6";
pub const PRODUCT_DUALSHOCK4: &str = "pid_09cc";
pub const USAGE_PAGE_GENERIC_DESKTOP: u16 = 0x01;
pub const USAGE_GAMEPAD: u16 = 0x05;

/// The controller models this crate can drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PadModel {
    DualSense,
    DualShock4,
}

impl PadModel {
    pub fn name(self) -> &'static str {
        match self {
            PadModel::DualSense => "dualsense",
            PadModel::DualShock4 => "dualshock4",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PadInfo {
    pub path: String,
    /// Stable per-pad identity ([`pad_identity`]): HID serial when the
    /// pad exposes one, else the transport-stable path instance. Keys
    /// the multi-pad registry and the player-order config.
    pub identity: String,
    pub model: PadModel,
    pub usage_page: u16,
    pub usage: u16,
    pub input_report_len: u16,
    pub output_report_len: u16,
    pub feature_report_len: u16,
}

/// The stable per-pad identity used for player order: the HID serial
/// number when the pad exposes one, otherwise the transport-stable
/// instance segment of the device path (a BTHENUM instance carries the
/// controller's Bluetooth MAC, a USB instance its physical port).
/// Sanitized to config-safe characters.
pub fn pad_identity(path: &str, serial: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '&'))
            .take(48)
            .collect()
    };
    let s = clean(serial);
    if !s.is_empty() {
        return s;
    }
    let l = path.to_ascii_lowercase();
    // `\\?\hid#vid_…#<instance>#{guid}` - the segment between the last
    // two `#`s is the instance the transport keeps stable.
    let seg = l.rsplit('#').nth(1).unwrap_or(&l);
    let s = clean(seg);
    if s.is_empty() {
        clean(&l)
    } else {
        s
    }
}

/// The model for an ALREADY-lowercased device path (USB `vid_054c&pid_…`
/// and BTHENUM `vid&0002054c_pid&…` forms), or None for anything the
/// crate cannot drive. Enumeration never opens an unmodeled pad: the
/// write layer (CRC'd BT reports, feature opcodes) is unsafe to fire
/// blindly at a device whose report layout is unknown.
pub fn model_from_path(l: &str) -> Option<PadModel> {
    if !(l.contains(VENDOR_ID_SONY) || l.contains("vid&0002054c")) {
        return None;
    }
    if l.contains(PRODUCT_DUALSENSE) || l.contains("pid&0ce6") {
        return Some(PadModel::DualSense);
    }
    if l.contains(PRODUCT_DUALSHOCK4) || l.contains("pid&09cc") {
        return Some(PadModel::DualShock4);
    }
    None
}

/// DualSense-only match on an ALREADY-lowercased path. Deliberately
/// separate from `model_from_path`: the game shim (`asi.rs`) tracks pad
/// handles through this predicate and must never hook a DualShock 4 —
/// it would run DualSense-shaped transforms on DS4 frames (the Phase 0
/// gate in docs/pad-profiles-plan.md).
pub fn lower_matches(l: &str) -> bool {
    model_from_path(l) == Some(PadModel::DualSense)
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
            let Some(model) = model_from_path(&path.to_ascii_lowercase()) else {
                continue;
            };
            let Some((caps, serial)) = probe_caps(&path) else {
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
                    identity: pad_identity(&path, &serial),
                    path,
                    model,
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

/// Interface path for one enumerated device interface. Shared with
/// the stream module's ViGEmBus virtual-pad enumeration.
pub(crate) unsafe fn interface_path(set: isize, did: &SpDeviceInterfaceData) -> Option<String> {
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

/// Caps + HID serial for one device path. Shared with the stream
/// module's ViGEmBus virtual-pad enumeration.
pub(crate) unsafe fn probe_caps(path: &str) -> Option<(HidpCaps, String)> {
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
    // Stable identity: the HID serial number, read while the probe
    // handle is open. Empty on pads that do not expose one.
    let mut serial_w = [0u16; 64];
    let serial = if HidD_GetSerialNumberString(
        handle,
        serial_w.as_mut_ptr() as *mut c_void,
        (serial_w.len() as u32) * 2,
    ) != 0
    {
        let len = serial_w
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(serial_w.len());
        String::from_utf16_lossy(&serial_w[..len])
    } else {
        String::new()
    };
    HidD_FreePreparsedData(preparsed);
    CloseHandle(handle);
    if status == HIDP_STATUS_SUCCESS {
        Some((caps, serial))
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
///
/// Periodic output traffic so a pad over Bluetooth does not power down
/// and a USB DualSense keeps its audio config (the pad drops it when
/// the UAC stream re-opens — game launches). DualShock4 over USB needs
/// nothing: no audio config to hold and no reliance on output traffic.
pub fn spawn_keepalive(model: crate::pad::PadModel, device_path: &str) {
    let path = device_path.to_string();
    std::thread::spawn(move || {
        let is_usb = path.to_ascii_lowercase().contains("&mi_");
        if model == crate::pad::PadModel::DualShock4 && is_usb {
            return;
        }
        let mut seq: u8 = 0;
        // One persistent handle; reopen only when a write fails. Reports
        // are valid shapes with correct CRC (BT) — a CRC-less write upsets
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
                    } else if model == crate::pad::PadModel::DualShock4 {
                        crate::bt::ds4_keepalive_report()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_from_device_paths() {
        assert_eq!(
            model_from_path(r"\\?\hid#vid_054c&pid_0ce6&mi_03#8&1abcb8b5&0&0000#{g}"),
            Some(PadModel::DualSense)
        );
        assert_eq!(
            model_from_path(
                r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&0ce6#9&1#{g}"
            ),
            Some(PadModel::DualSense)
        );
        assert_eq!(
            model_from_path(r"\\?\hid#vid_054c&pid_09cc&mi_03#7&cd9a087&0&0003#{g}"),
            Some(PadModel::DualShock4)
        );
        assert_eq!(
            model_from_path(
                r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&09cc#9&1#{g}"
            ),
            Some(PadModel::DualShock4)
        );
        // Unknown Sony and non-Sony devices never match (no blind writes).
        assert_eq!(
            model_from_path(r"\\?\hid#vid_054c&pid_05c4&mi_00#{g}"),
            None
        );
        assert_eq!(
            model_from_path(r"\\?\hid#vid_0461&pid_4002&mi_00#{g}"),
            None
        );
    }

    /// The shim predicate must stay DualSense-only: widening it would
    /// make asi.rs track DS4 handles and run DualSense transforms on
    /// DS4 frames (Phase 0 gate, docs/pad-profiles-plan.md).
    #[test]
    fn shim_predicate_is_dualsense_only() {
        assert!(lower_matches("vid_054c&pid_0ce6"));
        assert!(!lower_matches("vid_054c&pid_09cc"));
        assert!(!lower_matches("vid_054c&pid_05c4"));
    }

    /// Stable identities: the HID serial wins when present, otherwise
    /// the transport-stable instance segment of the path (BT MAC / USB
    /// port), sanitized to config-safe characters.
    #[test]
    fn identity_prefers_serial_then_path_instance() {
        assert_eq!(pad_identity("anything", "AB12-CD34"), "AB12-CD34");
        let usb = r"\\?\hid#vid_054c&pid_0ce6&mi_03#8&1abcb8b5&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        assert_eq!(pad_identity(usb, ""), "8&1abcb8b5&0&0000");
        let bt = r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&0ce6#7&2d5b6a8b&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        assert_eq!(pad_identity(bt, ""), "7&2d5b6a8b&0&0000");
        // Config-hostile characters are dropped, not escaped.
        assert_eq!(pad_identity("x", "a\"b\nc"), "abc");
    }
}
