//! Sends one command to DanteTL's command pipe (same call the
//! `mdrv:dantetl-*` chords make from the daemon). Usage:
//!   cargo run --release --example dtl_probe -- overlay|capture
use mdrv_ds as mdrv;

fn main() {
    let cmd = std::env::args().nth(1).unwrap_or_else(|| "overlay".into());
    match mdrv::ipc::send_command("dantetl-commands", &cmd) {
        Ok(()) => println!("ok: '{cmd}' sent"),
        Err(code) => println!("FAILED: win32 error {code} (DanteTL running?)"),
    }
}
