//! Manual probe for the endpoint-volume COM module:
//! `cargo run --release --example volume_probe`
use mdrv_ds as mdrv;

fn main() {
    match mdrv::volume::read() {
        Some(v) => println!("read: {}% muted={}", v.percent, v.muted),
        None => println!("read FAILED"),
    }
    for up in [true, false] {
        match mdrv::volume::step(up) {
            Some(v) => println!("step({up}): {}% muted={}", v.percent, v.muted),
            None => println!("step({up}) FAILED"),
        }
    }
    match mdrv::volume::toggle_mute() {
        Some(v) => println!("toggle_mute: {}% muted={}", v.percent, v.muted),
        None => println!("toggle_mute FAILED"),
    }
    match mdrv::volume::toggle_mute() {
        Some(v) => println!("toggle_mute back: {}% muted={}", v.percent, v.muted),
        None => println!("toggle_mute back FAILED"),
    }
}
