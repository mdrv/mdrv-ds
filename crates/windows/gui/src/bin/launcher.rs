//! Runs the launcher directly on the machine's native backend.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "windows")]
use nsh_platform_windows as platform;

#[cfg(target_os = "windows")]
fn main() -> impl std::process::Termination {
    // Single instance + the daemon's "nav on" signal, before anything
    // else opens windows.
    mdrv_ds_gui::launcher::hold_single_instance();
    // A windows-subsystem exe: stderr goes nowhere, so the platform's
    // warnings land in this file next to the gui's own log.
    let log = std::env::var_os("LOCALAPPDATA").map(|d| {
        std::path::PathBuf::from(d)
            .join("mdrv-ds-windows")
            .join("launcher-stderr.log")
    });
    match log.and_then(|p| {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
            .ok()
    }) {
        Some(file) => env_logger::Builder::from_env(
            env_logger::Env::default().default_filter_or("debug"),
        )
        .target(env_logger::Target::Pipe(Box::new(file)))
        .init(),
        None => env_logger::init(),
    }
    platform::run_app(
        // `windows.overlay`: the launcher window is a frameless fullscreen
        // overlay window (and the layer-shell `layerKeyboard: exclusive`
        // grant the Linux port will need).
        platform::AppSource::Rust(
            platform::Root::of::<mdrv_ds_gui::launcher::Launcher>()
                .capabilities_json(r#"{"windows":{"overlay":true}}"#),
        ),
        platform::AppOptions {
            title: "mdrv-ds launcher".to_owned(),
            app_id: "id.mdrv.ds.launcher".to_owned(),
            // The host window hides itself at once; this size is what
            // flashes before that.
            size: (320, 200),
            transparent: true,
            skip_taskbar: true,
            ..Default::default()
        },
    )
}

#[cfg(not(target_os = "windows"))]
compile_error!("mdrv-ds-launcher is Windows-only for now (the Linux port adds nsh-platform-linux).");
