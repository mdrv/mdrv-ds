//! Runs the Rust application directly on the machine's native backend.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "windows")]
use nsh_platform_windows as platform;

#[cfg(target_os = "windows")]
fn icon_path() -> Option<std::path::PathBuf> {
    // Deployed: icon.ico sits next to mdrv-ds-gui.exe; dev builds fall
    // back to the crate dir (gui/icon.ico).
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("icon.ico")))
        .filter(|p| p.exists())
        .or_else(|| {
            let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("icon.ico");
            p.exists().then_some(p)
        })
}

#[cfg(target_os = "windows")]
fn main() -> impl std::process::Termination {
    // The app is a windows-subsystem exe: stderr goes nowhere, so the
    // platform's warnings (denied windows, failed pipes) land in this
    // file next to the daemon's log instead.
    let log = std::env::var_os("LOCALAPPDATA").map(|d| {
        std::path::PathBuf::from(d)
            .join("mdrv-ds")
            .join("gui-stderr.log")
    });
    match log.and_then(|p| {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
            .ok()
    }) {
        Some(file) => {
            env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("debug"))
                .target(env_logger::Target::Pipe(Box::new(file)))
                .init()
        }
        None => env_logger::init(),
    }
    platform::run_app(
        platform::AppSource::Rust(platform::Root::of::<mdrv_ds_gui::App>()),
        platform::AppOptions {
            title: "mdrv-ds".to_owned(),
            app_id: "id.mdrv.ds".to_owned(),
            size: (420, 640),
            icon: icon_path(),
            ..Default::default()
        },
    )
}

#[cfg(not(target_os = "windows"))]
compile_error!("mdrv-ds-gui is Windows-only for now (the daemon is Windows-only).");
