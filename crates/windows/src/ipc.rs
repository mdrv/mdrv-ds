//! Tiny named-pipe client: one-shot command sends to local pipe servers.
//! Currently targets DanteTL's command pipe (the patched artifact exposes
//! `\\.\pipe\dantetl-commands` and maps "overlay"/"capture" onto its
//! shortcut path). The daemon calls this from chord side threads.

const GENERIC_WRITE: u32 = 0x4000_0000;
const OPEN_EXISTING: u32 = 3;

#[link(name = "kernel32")]
extern "system" {
    fn CreateFileW(
        filename: *const u16,
        desired_access: u32,
        share_mode: u32,
        security_attributes: *const std::ffi::c_void,
        creation_disposition: u32,
        flags_and_attributes: u32,
        template_file: *const std::ffi::c_void,
    ) -> *mut std::ffi::c_void;
    fn WriteFile(
        file: *mut std::ffi::c_void,
        buffer: *const u8,
        bytes_to_write: u32,
        bytes_written: *mut u32,
        overlapped: *const std::ffi::c_void,
    ) -> i32;
    fn CloseHandle(object: *mut std::ffi::c_void) -> i32;
    fn GetLastError() -> u32;
}

fn wide(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Write one newline-terminated command to a message-mode pipe server.
/// `Err(code)` carries the Win32 error when nobody listens (ERROR_FILE_
/// NOT_FOUND, 2) or the write fails.
pub fn send_command(pipe: &str, message: &str) -> Result<(), u32> {
    let name = wide(&format!(r"\\.\pipe\{pipe}"));
    let mut payload = message.as_bytes().to_vec();
    payload.push(b'\n');
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null(),
        )
    };
    if handle as usize == usize::MAX {
        return Err(unsafe { GetLastError() });
    }
    let ok = unsafe {
        let mut written = 0u32;
        let ok = WriteFile(
            handle,
            payload.as_ptr(),
            payload.len() as u32,
            &mut written,
            std::ptr::null(),
        );
        CloseHandle(handle);
        ok
    };
    if ok == 0 {
        return Err(unsafe { GetLastError() });
    }
    Ok(())
}
