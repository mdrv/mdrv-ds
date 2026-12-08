//! Standalone toast check: shows the shot toast for a few seconds.
fn main() {
    mdrv_ds_gui::toast::show(
        true,
        "toast-probe.png".to_string(),
        128,
        "top-left".to_string(),
    );
    std::thread::sleep(std::time::Duration::from_secs(6));
    println!("toast probe done");
}
