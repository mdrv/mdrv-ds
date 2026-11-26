//! Manual probe for the Share-button capture path: captures the whole
//! virtual desktop to the default folder (no sound), then reports where
//! the PNG landed or why it failed. Run from a real desktop session -
//! a headless service has no GDI desktop to grab.
//!
//! ```text
//! cargo run --release --example shot_probe
//! ```

fn main() {
    let (path, err) = mdrv_ds::capture::run_shot(None, false, None);
    if err.is_empty() {
        println!("ok: {path}");
    } else {
        println!("FAILED: {err}");
        std::process::exit(1);
    }
}
