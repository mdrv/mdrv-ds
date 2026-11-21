//! Runs the Rust application directly on the machine's native backend.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "windows")]
use nsh_platform_windows as platform;

#[cfg(target_os = "windows")]
fn main() -> impl std::process::Termination {
    env_logger::init();
    platform::run_app(
        platform::AppSource::Rust(platform::Root::of::<mdrv_ds_gui::App>()),
        platform::AppOptions {
            title: "mdrv-ds".to_owned(),
            app_id: "id.mdrv.ds".to_owned(),
            size: (420, 640),
            ..Default::default()
        },
    )
}

#[cfg(not(target_os = "windows"))]
compile_error!("mdrv-ds-gui is Windows-only for now (the daemon is Windows-only).");
