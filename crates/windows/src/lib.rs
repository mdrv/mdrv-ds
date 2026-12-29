pub mod asi;
pub mod autostart;
pub mod bt;
pub mod buttons;
pub mod calibration;
pub mod capture;
pub mod chords;
pub mod config;
pub mod dashnav;
pub mod deadzone;
pub mod ffi;
pub mod ipc;
pub mod jack;
pub mod mouse;
pub mod nav;
pub mod opusenc;
pub mod pad;
pub mod pin;
pub mod pipe;
pub mod resample;
pub mod sink;
pub mod stream;
pub mod volume;
pub mod wasapi;

/// Timestamped log line to stdout (the daemon redirects stdout to
/// daemon.log) and into the pipe server's ring (the GUI's log tail).
pub fn logln(s: &str) {
    let line = format!("[{}] {}", crate::ffi::local_hms(), s);
    crate::pipe::capture_log(&line);
    println!("{line}");
}
