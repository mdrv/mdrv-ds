//! Runs the launcher directly on the machine's native backend.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "windows")]
use nsh_platform_windows as platform;

/// Taskbar/window icon: deployed trees keep icon.ico next to the exe;
/// dev builds fall back to the crate dir (gui/icon.ico). Same rule as
/// the dashboard bin.
fn icon_path() -> Option<std::path::PathBuf> {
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
    // Single instance + the daemon's "nav on" signal, before anything
    // else opens windows.
    mdrv_ds_gui::launcher::hold_single_instance();
    // A windows-subsystem exe: stderr goes nowhere, so the platform's
    // warnings land in this file next to the gui's own log.
    let log = std::env::var_os("LOCALAPPDATA").map(|d| {
        let dir = std::path::PathBuf::from(d).join("mdrv-ds");
        let _ = std::fs::create_dir_all(&dir);
        dir.join("launcher-stderr.log")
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
    // What the app declares it may reach, built from the user's own
    // config: the overlay grant (the layer-shell surface the Linux port
    // opens), and read roots for exactly the folders games.toml names
    // as cover and background sources, plus the processed-background
    // cache. `application` stays granted even though the launcher has
    // no tray: quitting does (the corner X, escape).
    let mut caps = nsh_core::access::Capabilities::default();
    let mut windows = nsh_core::access::WindowsGrant::default();
    windows.overlay = true;
    caps.windows = Some(windows);
    caps.application = true;
    let mut roots: Vec<String> = vec![
        mdrv_ds_gui::background::cache_dir()
            .to_string_lossy()
            .into_owned(),
    ];
    for game in mdrv_ds_gui::launcher::load_games() {
        for source in [&game.cover, &game.background] {
            if let Some(dir) = source
                .as_deref()
                .and_then(|c| std::path::Path::new(c).parent())
            {
                let dir = dir.to_string_lossy().into_owned();
                if !roots.contains(&dir) {
                    roots.push(dir);
                }
            }
        }
    }
    caps.fs.read = roots;
    platform::run_app(
        platform::AppSource::Rust(
            platform::Root::of::<mdrv_ds_gui::launcher::Launcher>().capabilities(caps),
        ),
        platform::AppOptions {
            title: "mdrv-ds launcher".to_owned(),
            app_id: "id.mdrv.ds.launcher".to_owned(),
            // The host window hides itself at once; this size is what
            // flashes before that.
            size: (320, 200),
            transparent: true,
            skip_taskbar: true,
            icon: icon_path(),
            ..Default::default()
        },
    )
}

#[cfg(not(target_os = "windows"))]
compile_error!(
    "mdrv-ds-launcher is Windows-only for now (the Linux port adds nsh-platform-linux)."
);
