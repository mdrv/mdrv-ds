use std::ffi::c_void;

pub const DIGCF_PRESENT: u32 = 0x0000_0002;
pub const DIGCF_DEVICEINTERFACE: u32 = 0x0000_0010;
pub const GENERIC_READ: u32 = 0x8000_0000;
pub const GENERIC_WRITE: u32 = 0x4000_0000;
pub const FILE_SHARE_READ: u32 = 0x0000_0001;
pub const FILE_SHARE_WRITE: u32 = 0x0000_0002;
pub const OPEN_EXISTING: u32 = 3;
pub const PAGE_READWRITE: u32 = 4;
pub const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
pub const ERROR_IO_PENDING: u32 = 997;
pub const HIDP_STATUS_SUCCESS: i32 = 0x0011_0000;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Guid {
    pub d0: u32,
    pub d1: u16,
    pub d2: u16,
    pub d3: [u8; 8],
}

pub const GUID_DEVINTERFACE_HID: Guid = Guid {
    d0: 0x4D1E_55B2,
    d1: 0xF16F,
    d2: 0x11CF,
    d3: [0x88, 0xCB, 0x00, 0x11, 0x11, 0x00, 0x00, 0x30],
};

#[repr(C)]
pub struct SpDeviceInterfaceData {
    pub cb_size: u32,
    pub interface_class_guid: Guid,
    pub flags: u32,
    pub reserved: usize,
}

impl SpDeviceInterfaceData {
    pub fn new() -> Self {
        Self {
            cb_size: std::mem::size_of::<Self>() as u32,
            interface_class_guid: Guid {
                d0: 0,
                d1: 0,
                d2: 0,
                d3: [0; 8],
            },
            flags: 0,
            reserved: 0,
        }
    }
}

#[repr(C)]
pub struct SpDeviceInterfaceDetailData {
    pub cb_size: u32,
    pub device_path: u16,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct HidpCaps {
    pub usage: u16,
    pub usage_page: u16,
    pub input_report_byte_length: u16,
    pub output_report_byte_length: u16,
    pub feature_report_byte_length: u16,
    pub reserved: [u16; 17],
    pub number_link_collection_nodes: u16,
    pub number_input_button_caps: u16,
    pub number_input_value_caps: u16,
    pub number_output_button_caps: u16,
    pub number_output_value_caps: u16,
    pub number_feature_button_caps: u16,
    pub number_feature_value_caps: u16,
}

#[link(name = "kernel32")]
extern "system" {
    pub fn GetModuleHandleW(name: *const u16) -> isize;
    pub fn GetModuleFileNameW(module: isize, buf: *mut u16, len: u32) -> u32;
    pub fn GetProcAddress(module: isize, name: *const u8) -> usize;
    pub fn LoadLibraryW(name: *const u16) -> isize;
    pub fn VirtualProtect(
        address: *mut c_void,
        size: usize,
        new_protect: u32,
        old_protect: *mut u32,
    ) -> i32;
    pub fn GetLastError() -> u32;
    pub fn OutputDebugStringW(text: *const u16);
    pub fn CreateMutexW(attributes: *mut c_void, initial_owner: i32, name: *const u16) -> isize;
    pub fn CreateFileW(
        file_name: *const u16,
        desired_access: u32,
        share_mode: u32,
        security_attributes: *mut c_void,
        creation_disposition: u32,
        flags_and_attributes: u32,
        template_file: *mut c_void,
    ) -> isize;
    pub fn CloseHandle(handle: isize) -> i32;
    pub fn GetCurrentThreadId() -> u32;
    pub fn DeviceIoControl(
        device: isize,
        io_control_code: u32,
        in_buffer: *mut c_void,
        in_buffer_size: u32,
        out_buffer: *mut c_void,
        out_buffer_size: u32,
        bytes_returned: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
}

#[repr(C)]
struct BluetoothFindRadioParams {
    dw_size: u32,
}

#[link(name = "bthprops")]
extern "system" {
    fn BluetoothFindFirstRadio(params: *const BluetoothFindRadioParams, radio: *mut isize)
        -> isize;
    fn BluetoothFindNextRadio(find: isize, radio: *mut isize) -> i32;
    fn BluetoothFindRadioClose(handle: isize) -> i32;
}

/// IOCTL_BTH_DISCONNECT_DEVICE: drops an active Bluetooth connection by
/// BD_ADDR (the pad then reconnects or powers off).
pub const IOCTL_BTH_DISCONNECT_DEVICE: u32 = 0x0041_000C;

/// Disconnect a Bluetooth device by its 48-bit address. Pads are the
/// multi-radio case: a USB dongle next to the built-in radio, and the
/// pad lives on ONE of them — the first radio `BluetoothFindFirstRadio`
/// surfaces is arbitrary, and a disconnect aimed at the wrong radio
/// (or at the other BLUETOOTH_ADDRESS byte order) just answers
/// ERROR_NOT_FOUND (1167) without touching anything. So issue the
/// ioctl on EVERY radio in BOTH byte orders and stop at the first
/// success. Returns true when some radio dropped the link.
pub fn bt_disconnect_addr(addr: u64) -> bool {
    unsafe {
        let params = BluetoothFindRadioParams {
            dw_size: std::mem::size_of::<BluetoothFindRadioParams>() as u32,
        };
        let mut radio: isize = 0;
        let find = BluetoothFindFirstRadio(&params, &mut radio);
        if find == 0 {
            return false;
        }
        let swapped = addr.swap_bytes();
        let mut ok = false;
        loop {
            if radio == 0 {
                break;
            }
            for value in [addr, swapped] {
                let mut returned: u32 = 0;
                let mut a = value;
                if DeviceIoControl(
                    radio,
                    IOCTL_BTH_DISCONNECT_DEVICE,
                    &mut a as *mut u64 as *mut c_void,
                    8,
                    std::ptr::null_mut(),
                    0,
                    &mut returned,
                    std::ptr::null_mut(),
                ) != 0
                {
                    ok = true;
                    break;
                }
            }
            CloseHandle(radio);
            radio = 0;
            if BluetoothFindNextRadio(find, &mut radio) == 0 {
                break;
            }
        }
        BluetoothFindRadioClose(find);
        ok
    }
}

#[link(name = "setupapi")]
extern "system" {
    pub fn SetupDiGetClassDevsW(
        class_guid: *const Guid,
        enumerator: *const u16,
        hwnd_parent: isize,
        flags: u32,
    ) -> isize;
    pub fn SetupDiEnumDeviceInterfaces(
        device_info_set: isize,
        device_info_data: *const c_void,
        interface_class_guid: *const Guid,
        member_index: u32,
        device_interface_data: *mut SpDeviceInterfaceData,
    ) -> i32;
    pub fn SetupDiGetDeviceInterfaceDetailW(
        device_info_set: isize,
        device_interface_data: *const SpDeviceInterfaceData,
        device_interface_detail_data: *mut SpDeviceInterfaceDetailData,
        device_interface_detail_data_size: u32,
        required_size: *mut u32,
        device_info_data: *mut c_void,
    ) -> i32;
    pub fn SetupDiDestroyDeviceInfoList(device_info_set: isize) -> i32;
}

#[link(name = "hid")]
extern "system" {
    pub fn HidD_GetPreparsedData(hid_device_object: isize, preparsed_data: *mut *mut c_void)
        -> i32;
    pub fn HidD_FreePreparsedData(preparsed_data: *mut c_void) -> i32;
    pub fn HidP_GetCaps(preparsed_data: *mut c_void, capabilities: *mut HidpCaps) -> i32;
    pub fn HidD_SetFeature(
        hid_device_object: isize,
        report_buffer: *mut c_void,
        report_buffer_len: u32,
    ) -> i32;
    pub fn HidD_GetFeature(
        hid_device_object: isize,
        report_buffer: *mut c_void,
        report_buffer_len: u32,
    ) -> i32;
    /// UTF-16 serial number string of the device (fails when the device
    /// exposes none). Backs the stable per-pad identity used for player
    /// order.
    pub fn HidD_GetSerialNumberString(
        hid_device_object: isize,
        buffer: *mut c_void,
        buffer_len: u32,
    ) -> i32;
}

#[link(name = "winmm")]
extern "system" {
    pub fn timeBeginPeriod(period: u32) -> u32;
    pub fn timeEndPeriod(period: u32) -> u32;
}

#[link(name = "kernel32")]
extern "system" {
    /// Detach the calling process from its console (closes the window a
    /// scheduled task would otherwise keep open).
    pub fn FreeConsole() -> i32;
    pub fn GetLocalTime(system_time: *mut SystemTime);
}

/// Windows LOCALTIME structure (field order per winbase.h).
#[repr(C)]
pub struct SystemTime {
    pub year: u16,
    pub month: u16,
    pub day_of_week: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub milliseconds: u16,
}

/// Local time as HH:MM:SS for log lines.
pub fn local_hms() -> String {
    unsafe {
        let mut st = SystemTime {
            year: 0,
            month: 0,
            day_of_week: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            milliseconds: 0,
        };
        GetLocalTime(&mut st);
        format!("{:02}:{:02}:{:02}", st.hour, st.minute, st.second)
    }
}

// ---- single-instance guard (Windows flock equivalent) ---------------------

/// Single-instance guard (named mutex = flock equivalent): name-based,
/// so it catches every daemon regardless of which exe path launched it;
/// released automatically on exit or crash.
pub const DAEMON_MUTEX_NAME: &str = "Local\\mdrv-ds-windows-daemon";

/// The launcher app holds this for its lifetime; the daemon reads its
/// existence as "the launcher is open — drive it with the pad" and a
/// second launcher exits quietly.
pub const LAUNCHER_MUTEX_NAME: &str = "Local\\mdrv-ds-launcher";

/// A held named mutex; released on drop or process death (flock parity:
/// crashes cannot leave the lock stuck).
pub struct DaemonMutex {
    handle: isize,
}

impl DaemonMutex {
    /// Try to acquire. `Err(())` = another daemon already holds it.
    pub fn acquire(name: &str) -> Result<DaemonMutex, ()> {
        let w = wide0(name);
        let handle = unsafe { CreateMutexW(std::ptr::null_mut(), 1, w.as_ptr()) };
        if handle == 0 {
            return Err(());
        }
        if unsafe { GetLastError() } == 183 {
            // ERROR_ALREADY_EXISTS: another instance owns it
            unsafe {
                CloseHandle(handle);
            }
            return Err(());
        }
        Ok(DaemonMutex { handle })
    }
}

impl Drop for DaemonMutex {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

/// True when a daemon instance already holds the guard mutex (used by
/// `daemon --detach` to fail fast before spawning a child).
pub fn mutex_held_elsewhere(name: &str) -> bool {
    let w = wide0(name);
    let handle = unsafe { CreateMutexW(std::ptr::null_mut(), 0, w.as_ptr()) };
    if handle == 0 {
        return false;
    }
    let exists = unsafe { GetLastError() } == 183;
    unsafe {
        CloseHandle(handle);
    }
    exists
}

#[cfg(test)]
mod mutex_tests {
    use super::*;

    #[test]
    fn daemon_mutex_excludes_and_releases() {
        let name = "Local\\mdrv-ds-windows-test-mutex";
        let g1 = DaemonMutex::acquire(name);
        assert!(g1.is_ok(), "first acquire succeeds");
        assert!(
            DaemonMutex::acquire(name).is_err(),
            "second acquire while held must fail"
        );
        assert!(mutex_held_elsewhere(name), "held_elsewhere sees it");
        drop(g1);
        assert!(
            DaemonMutex::acquire(name).is_ok(),
            "acquire succeeds after release"
        );
        assert!(!mutex_held_elsewhere(
            name.replace("test-", "never-").as_str()
        ));
    }
}

pub fn wide0(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub unsafe fn wide_len(p: *const u16) -> usize {
    let mut n = 0usize;
    while *p.add(n) != 0 {
        n += 1;
    }
    n
}

pub fn debug_str(s: &str) {
    let w = wide0(s);
    unsafe {
        OutputDebugStringW(w.as_ptr());
    }
}

pub fn proc_addr(module: isize, name: &[u8]) -> usize {
    debug_assert!(name.last() == Some(&0));
    unsafe { GetProcAddress(module, name.as_ptr()) }
}

// --- key chord combos (user32) -----------------------------------------

#[link(name = "user32")]
extern "system" {
    pub fn keybd_event(vk: u8, scan: u8, flags: u32, extra: usize);
    pub fn GetForegroundWindow() -> isize;
    pub fn SetForegroundWindow(hwnd: isize) -> i32;
    pub fn SetWindowPos(
        hwnd: isize,
        after: isize,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> i32;
    pub fn IsWindow(hwnd: isize) -> i32;
    pub fn IsWindowVisible(hwnd: isize) -> i32;
    pub fn IsIconic(hwnd: isize) -> i32;
    pub fn GetWindowTextW(hwnd: isize, buf: *mut u16, max: i32) -> i32;
    pub fn GetWindowLongPtrW(hwnd: isize, index: i32) -> isize;
    pub fn AttachThreadInput(id_attach: u32, id_to: u32, attach: i32) -> i32;
    pub fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
}

const KEYEVENTF_KEYUP: u32 = 0x0002;

fn key_tap(vk: u16) {
    unsafe {
        keybd_event(vk as u8, 0, 0, 0);
        keybd_event(vk as u8, 0, KEYEVENTF_KEYUP, 0);
    }
}

fn key_down(vk: u16) {
    unsafe { keybd_event(vk as u8, 0, 0, 0) }
}

fn key_up(vk: u16) {
    unsafe { keybd_event(vk as u8, 0, KEYEVENTF_KEYUP, 0) }
}

/// Sends a Windows key combo the way the keyboard would: hold every
/// modifier in `mods`, tap `key`, release the modifiers in reverse.
/// The ~30 ms gaps matter: Game Bar and the Snipping Tool hook the
/// key-down, and a zero-gap synthetic sequence can arrive as one burst
/// they ignore.
///
/// Runs on the caller's thread; the daemon spawns a thread per chord
/// action so the HID read loop never stalls behind the ~90 ms this takes.
pub fn send_combo(mods: &[u16], key: u16) {
    for m in mods {
        key_down(*m);
    }
    std::thread::sleep(std::time::Duration::from_millis(30));
    key_tap(key);
    std::thread::sleep(std::time::Duration::from_millis(30));
    for m in mods.iter().rev() {
        key_up(*m);
    }
    std::thread::sleep(std::time::Duration::from_millis(30));
}

/// Taps one unmodified key (the launcher nav bridge: arrows, Enter,
/// Escape). Runs on the caller's thread; the daemon spawns a thread per
/// tap so the HID read loop never stalls.
pub fn send_key(vk: u16) {
    key_tap(vk);
}
