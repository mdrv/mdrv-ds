pub mod asi;
pub mod bt;
pub mod buttons;
pub mod calibration;
pub mod chords;
pub mod config;
pub mod deadzone;
pub mod ffi;
pub mod jack;
pub mod mouse;
pub mod opusenc;
pub mod pad;
pub mod resample;
pub mod sink;
pub mod wasapi;

/// Timestamped log line to stdout (the daemon redirects stdout to
/// daemon.log).
pub fn logln(s: &str) {
    println!("[{}] {}", crate::ffi::local_hms(), s);
}
