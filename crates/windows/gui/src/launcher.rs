//! mdrv-ds launcher: a fullscreen game-cover window driven by the pad.
//!
//! One borderless nsh window anchored to all four screen edges
//! (`screenAnchor: "all"`): on Wayland a layer-shell surface, on Windows
//! a plain frameless window. The game list comes from `games.toml` next
//! to the daemon's `config.toml`; every entry shows a cover (or its
//! title as a placeholder) and starts on Enter. The highlighted game's
//! background art shows behind the grid ([`crate::background`]):
//! cropped to 16:9, resized to 1080p, cached as AVIF, hash-matched to
//! the source file.
//!
//! Input rides on app-wide [`on_key`] bindings: arrows move the
//! selection, Enter starts the game, Escape leaves. The pad reaches
//! these through the daemon's nav bridge (D-pad and left stick tap the
//! arrows, cross Enter, circle Escape).

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::{Duration, Instant};

use crate::background::Backgrounds;
use crate::svg_data_uri;
use nsh_base::theme;
use nsh_core::desktop::{
    WindowAnchor, WindowAttributes, WindowFrame, WindowFrameStyle, WindowKind,
};
use nsh_core::element::ImageSrc;
use nsh_core::element::desktop::{current_window, displays, quit, window};
use nsh_core::prelude::*;
use serde::Deserialize;

/// How many covers one row of the grid wraps after.
const COLS: usize = 4;

/// Where `games.toml` lives: next to the daemon's `config.toml`
/// (`%USERPROFILE%\.config\mdrv-ds` on Windows — the same relative
/// path the Linux daemon reads, so synced dotfiles work unchanged).
/// A file left at `%APPDATA%\mdrv-ds` (the standalone layout) is still
/// read while the new one is absent.
pub fn games_path() -> Option<PathBuf> {
    let root = if cfg!(target_os = "windows") {
        std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(".config"))?
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?
    };
    let modern = root.join("mdrv-ds").join("games.toml");
    if modern.exists() {
        return Some(modern);
    }
    if cfg!(target_os = "windows") {
        if let Some(base) = std::env::var_os("APPDATA") {
            let legacy = PathBuf::from(base).join("mdrv-ds").join("games.toml");
            if legacy.exists() {
                return Some(legacy);
            }
        }
    }
    Some(modern)
}

/// One entry of `games.toml`'s `[[game]]` tables.
#[derive(Deserialize, Clone, PartialEq)]
pub struct Game {
    /// Shown under the cover.
    pub title: String,
    /// What starts: an absolute path or a name on `PATH`.
    pub exe: String,
    /// Working directory (default: the executable's folder; a game whose
    /// shim must load from its own folder needs this).
    #[serde(default)]
    pub dir: Option<String>,
    /// Extra arguments, split on whitespace.
    #[serde(default)]
    pub args: Option<String>,
    /// Cover art: an image file path or URL.
    #[serde(default)]
    pub cover: Option<String>,
    /// Wide art shown behind the grid while this game is highlighted.
    /// Any size works: it is cropped to 16:9, resized to 1080p and
    /// cached as AVIF (hash-matched to the file).
    #[serde(default)]
    pub background: Option<String>,
}

#[derive(Deserialize, Default)]
struct GamesFile {
    #[serde(default, rename = "game")]
    games: Vec<Game>,
}

/// Holds the launcher's guard mutex for the process lifetime. Two
/// readers: the daemon's nav bridge (mutex exists = "the launcher is
/// open, drive it with the pad") and this process itself (a second
/// launcher exits quietly instead of stacking a second overlay).
#[cfg(windows)]
pub fn hold_single_instance() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateMutexW(attrs: *mut std::ffi::c_void, owner: i32, name: *const u16) -> isize;
        fn GetLastError() -> u32;
    }
    const NAME: &str = "Local\\mdrv-ds-launcher";
    let w: Vec<u16> = NAME.encode_utf16().chain(std::iter::once(0)).collect();
    let handle = unsafe { CreateMutexW(std::ptr::null_mut(), 1, w.as_ptr()) };
    if handle != 0 && unsafe { GetLastError() } == 183 {
        // ERROR_ALREADY_EXISTS: another launcher owns it.
        std::process::exit(0);
    }
    // The handle is the presence signal: kept for a release before the
    // post-UI game guard, otherwise never closed (the OS mutex dies
    // with the process).
    LAUNCHER_MUTEX.store(handle, Ordering::SeqCst);
}

#[cfg(windows)]
static LAUNCHER_MUTEX: AtomicIsize = AtomicIsize::new(0);

/// No-op off Windows (the nav bridge is Windows-side; the Linux port
/// will grow its own summon path).
#[cfg(not(windows))]
pub fn hold_single_instance() {}

/// Drops the guard mutex before the game guard settles in.
/// The daemon reads the mutex's absence as "the launcher is closed"
/// and stops driving the pad into it, so a pinning launcher must let
/// it go while it keeps watching the game.
#[cfg(windows)]
fn release_single_instance() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CloseHandle(handle: isize) -> i32;
    }
    let handle = LAUNCHER_MUTEX.swap(0, Ordering::SeqCst);
    if handle != 0 {
        unsafe { CloseHandle(handle) };
    }
}

/// No-op off Windows.
#[cfg(not(windows))]
pub fn release_single_instance() {}

#[cfg(windows)]
static PIN_TREE: Mutex<Vec<u32>> = Mutex::new(Vec::new());

#[cfg(windows)]
static PIN_WINDOW: AtomicIsize = AtomicIsize::new(0);

/// After the UI quits: watch the launched game for its first visible
/// window, raise it above everything, and keep re-asserting topmost
/// while the game's process tree lives. Games recreate windows on
/// fullscreen toggles and updates, and wrapper exes hand off to child
/// processes — so the guard re-walks both the tree and the windows
/// every tick instead of pinning one hwnd once.
#[cfg(windows)]
fn pin_guard(pid: u32) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetWindowPos(
            hwnd: isize,
            after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        fn GetWindowLongPtrW(hwnd: isize, index: i32) -> isize;
        fn EnumWindows(
            cb: Option<unsafe extern "system" fn(hwnd: isize, lparam: isize) -> i32>,
            lparam: isize,
        ) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
        fn Process32FirstW(snapshot: isize, entry: *mut ProcessEntry) -> i32;
        fn Process32NextW(snapshot: isize, entry: *mut ProcessEntry) -> i32;
        fn CloseHandle(handle: isize) -> i32;
    }
    const SNAP_PROCESS: u32 = 0x2;
    const INVALID_HANDLE_VALUE: isize = -1;
    // Mirrors PROCESSENTRY32W.
    #[repr(C)]
    struct ProcessEntry {
        size: u32,
        usage: u32,
        pid: u32,
        heap: usize,
        module: u32,
        threads: u32,
        parent: u32,
        base: i32,
        flags: u32,
        exe: [u16; 260],
    }
    const HWND_TOPMOST: isize = -1;
    const SWP_NOSIZE: u32 = 0x1;
    const SWP_NOMOVE: u32 = 0x2;
    const SWP_NOACTIVATE: u32 = 0x10;
    const GWL_EXSTYLE: i32 = -20;
    const WS_EX_TOPMOST: isize = 0x0000_0008;

    unsafe extern "system" fn pin_find(hwnd: isize, _lparam: isize) -> i32 {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        let in_tree = PIN_TREE.lock().unwrap().contains(&pid);
        if in_tree && unsafe { IsWindowVisible(hwnd) } != 0 {
            PIN_WINDOW.store(hwnd, Ordering::SeqCst);
            return 0; // found one, stop enumerating
        }
        1
    }

    // Every pid in the launched process's tree (the root's pid stays
    // the ancestor key even after a stub exits: Windows keeps the
    // recorded parent pid).
    let tree = |root: u32| -> Vec<u32> {
        let mut all: Vec<(u32, u32)> = Vec::new();
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(SNAP_PROCESS, 0);
            if snapshot != INVALID_HANDLE_VALUE && snapshot != 0 {
                let mut entry = ProcessEntry {
                    size: std::mem::size_of::<ProcessEntry>() as u32,
                    usage: 0,
                    pid: 0,
                    heap: 0,
                    module: 0,
                    threads: 0,
                    parent: 0,
                    base: 0,
                    flags: 0,
                    exe: [0; 260],
                };
                if Process32FirstW(snapshot, &mut entry) != 0 {
                    loop {
                        all.push((entry.pid, entry.parent));
                        if Process32NextW(snapshot, &mut entry) == 0 {
                            break;
                        }
                    }
                }
                CloseHandle(snapshot);
            }
        }
        let mut ids = vec![root];
        let mut grew = true;
        while grew {
            grew = false;
            for (pid, parent) in &all {
                if ids.contains(parent) && !ids.contains(pid) {
                    ids.push(*pid);
                    grew = true;
                }
            }
        }
        // The root itself may have exited (wrapper exes hand off to a
        // child and die); it counts as alive only while a real entry —
        // the root or a linked descendant — is still in the snapshot.
        if ids.len() == 1 && !all.iter().any(|(pid, _)| *pid == root) {
            return Vec::new();
        }
        ids
    };
    // True while some process of the tree still shows in the snapshot.
    let alive = |root: u32| -> bool { !tree(root).is_empty() };
    let find_window = |tree: &[u32]| -> isize {
        *PIN_TREE.lock().unwrap() = tree.to_vec();
        PIN_WINDOW.store(0, Ordering::SeqCst);
        unsafe { EnumWindows(Some(pin_find), 0) };
        PIN_WINDOW.load(Ordering::SeqCst)
    };
    let raise = |hwnd: isize, why: &str| {
        let top = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } & WS_EX_TOPMOST != 0;
        if !top {
            unsafe {
                SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE,
                );
            }
            log::info!("launcher: {why} window {hwnd:#x} pinned above everything");
        }
    };

    let deadline = Instant::now() + Duration::from_secs(90);
    let mut hwnd = 0isize;
    while hwnd == 0 {
        if !alive(pid) {
            log::info!("launcher: game exited before opening a window; no pin");
            return;
        }
        let ids = tree(pid);
        hwnd = find_window(&ids);
        if Instant::now() >= deadline {
            break;
        }
        if hwnd == 0 {
            std::thread::sleep(Duration::from_millis(400));
        }
    }
    if hwnd == 0 {
        log::warn!("launcher: no game window in 90 s; pin skipped");
        return;
    }
    raise(hwnd, "game");
    unsafe { SetForegroundWindow(hwnd) };
    // Keep it there: re-check the tree's current window every couple of
    // seconds for as long as the game lives.
    loop {
        std::thread::sleep(Duration::from_secs(2));
        if !alive(pid) {
            log::info!("launcher: game closed; pin guard ends");
            return;
        }
        let ids = tree(pid);
        let cur = find_window(&ids);
        if cur != 0 {
            raise(cur, "game");
        }
    }
}

/// No-op off Windows.
#[cfg(not(windows))]
pub fn pin_guard(_pid: u32) {}

/// Reads `games.toml`; an unreadable or invalid file is an empty list
/// (the launcher still opens and says so).
pub fn load_games() -> Vec<Game> {
    let Some(path) = games_path() else {
        log::warn!("launcher: no games.toml location known");
        return Vec::new();
    };
    let src = match std::fs::read_to_string(&path) {
        Ok(src) => src,
        Err(e) => {
            log::warn!("launcher: {}: {e}", path.display());
            return Vec::new();
        }
    };
    match toml::from_str::<GamesFile>(&src) {
        Ok(file) => file.games,
        Err(e) => {
            log::warn!("launcher: {}: {e}", path.display());
            Vec::new()
        }
    }
}

/// Builds the command that starts `game` (its directory: the explicit
/// `dir`, else the exe's folder; `args` split on whitespace).
/// A transparent pixel stands in while a background layer has no art
/// (the layer stays mounted; there is nothing to decode).
fn buffered(uri: String) -> ImageSrc {
    if uri.is_empty() {
        ImageSrc::from(svg_data_uri(
            "<svg xmlns='http://www.w3.org/2000/svg' width='1' height='1'/>",
        ))
    } else {
        ImageSrc::from(uri)
    }
}

/// The configured background crossfade in milliseconds, from
/// config.toml's `[launcher]` `bg_fade_ms` (0: instant swap). Anything
/// unreadable keeps the default.
fn load_bg_fade_ms() -> u32 {
    const DEFAULT_MS: u32 = 300;
    #[derive(serde::Deserialize)]
    struct Config {
        launcher: Option<LauncherSection>,
    }
    #[derive(serde::Deserialize)]
    struct LauncherSection {
        #[serde(default)]
        bg_fade_ms: Option<u32>,
    }
    let Some(path) = games_path() else {
        return DEFAULT_MS;
    };
    let Some(dir) = path.parent() else {
        return DEFAULT_MS;
    };
    let Ok(text) = std::fs::read_to_string(dir.join("config.toml")) else {
        return DEFAULT_MS;
    };
    toml::from_str::<Config>(&text)
        .ok()
        .and_then(|config| config.launcher)
        .and_then(|launcher| launcher.bg_fade_ms)
        .unwrap_or(DEFAULT_MS)
}

fn command_for(game: &Game) -> std::process::Command {
    let mut cmd = std::process::Command::new(&game.exe);
    let dir: Option<PathBuf> = game.dir.as_deref().map(PathBuf::from).or_else(|| {
        std::path::Path::new(&game.exe)
            .parent()
            .map(|p| p.to_path_buf())
    });
    if let Some(dir) = dir {
        cmd.current_dir(dir);
    }
    if let Some(args) = game.args.as_deref() {
        for arg in args.split_whitespace() {
            cmd.arg(arg);
        }
    }
    cmd
}

/// Starts `game` and ends the launcher. The game outlives us: spawning
/// detaches, and a console game keeps its own window. A missing exe is
/// a warning only: the launcher stays open (uninstalled games dim in
/// the grid but remain navigable).
fn launch(game: &Game) {
    if !std::path::Path::new(&game.exe).exists() {
        log::warn!("launcher: not installed, staying open: {}", game.exe);
        return;
    }
    match command_for(game).spawn() {
        Ok(child) => {
            log::info!("launcher: started {}", game.title);
            // The guard pins the game and ends this process when done.
            // Quitting here would kill us before any watch could start
            // (the Windows platform exits run_app with process::exit),
            // and DesktopCommand::Quit queued from a foreign thread
            // never flushes — the message loop is parked with no input
            // — so the window just hides and the guard exits directly
            // when the game is over, which is what the platform does
            // anyway.
            std::thread::spawn(move || {
                release_single_instance();
                pin_guard(child.id());
                std::process::exit(0);
            });
        }
        Err(e) => log::warn!("launcher: {}: {e}", game.title),
    }
    current_window().hide();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_entry_parses() {
        let file: GamesFile = toml::from_str(
            r#"
            [[game]]
            title = "FINAL FANTASY XVI"
            exe = 'D:\Games\FINAL FANTASY XVI\ffxvi.exe'
            dir = 'D:\Games\FINAL FANTASY XVI'
            args = "--demo"
            cover = 'covers\ff16.jpg'
        "#,
        )
        .unwrap();
        assert_eq!(file.games.len(), 1);
        let g = &file.games[0];
        assert_eq!(g.title, "FINAL FANTASY XVI");
        assert_eq!(g.exe, r"D:\Games\FINAL FANTASY XVI\ffxvi.exe");
        assert_eq!(g.dir.as_deref(), Some(r"D:\Games\FINAL FANTASY XVI"));
        assert_eq!(g.args.as_deref(), Some("--demo"));
        assert_eq!(g.cover.as_deref(), Some(r"covers\ff16.jpg"));
    }

    #[test]
    fn the_optional_fields_are_optional() {
        let file: GamesFile =
            toml::from_str("[[game]]\ntitle = 'Pinball'\nexe = 'pinball.exe'\n").unwrap();
        let g = &file.games[0];
        assert!(g.dir.is_none() && g.args.is_none() && g.cover.is_none());
    }

    #[test]
    fn an_empty_file_is_an_empty_shelf() {
        let file: GamesFile = toml::from_str("").unwrap();
        assert!(file.games.is_empty());
    }

    #[test]
    fn a_broken_file_fails_cleanly() {
        let bad = "[[game]\ntitle = 'no close'";
        assert!(toml::from_str::<GamesFile>(bad).is_err());
    }

    #[test]
    fn the_launch_dir_falls_back_to_the_exe_folder() {
        let g = Game {
            title: "T".into(),
            exe: r"C:\Games\T\t.exe".into(),
            dir: None,
            args: None,
            cover: None,
            background: None,
        };
        let cmd = command_for(&g);
        assert_eq!(
            cmd.get_current_dir(),
            Some(std::path::Path::new(r"C:\Games\T"))
        );
    }

    #[test]
    fn args_split_and_an_explicit_dir_wins() {
        let g = Game {
            title: "T".into(),
            exe: r"C:\Games\T\t.exe".into(),
            dir: Some(r"D:\Games\T".into()),
            args: Some("-full  -windowed".into()),
            cover: None,
            background: None,
        };
        let cmd = command_for(&g);
        assert_eq!(
            cmd.get_current_dir(),
            Some(std::path::Path::new(r"D:\Games\T"))
        );
        // get_args(): program + the two split args
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, ["-full", "-windowed"]);
    }
}

/// The launcher app: hides the host window and shows the fullscreen
/// overlay window over it.
#[component]
pub fn Launcher() -> impl IntoElement {
    let games = signal(load_games());
    let selected = signal(0usize);
    let open = signal(true);
    // The background crossfades between games: the outgoing art drops to
    // a back layer and holds while the incoming one fades in above it.
    // The fade is a UI-thread animated value; its length is config.toml's
    // [launcher] bg_fade_ms (0: instant swap).
    let bg_fade_ms = load_bg_fade_ms();
    let back_bg = signal(String::new());
    let front_bg = signal(String::new());
    // Both layers crossfade over the solid theme background, so the
    // combined art intensity stays ~constant: the outgoing art rides
    // back_op down while the incoming one rides front_op up. The
    // interpolated nodes are made here, in the component's owner: a
    // node made inside the content closure is kept by that ephemeral
    // owner, which drops right after the tree is built — the node is
    // released and the fade freezes wherever it was.
    let front_op = animated_value(1.0);
    let front_dim = front_op.interpolate(&[0.0, 1.0], &[0.0, 0.35]);
    let back_op = animated_value(0.0);
    let back_dim = back_op.interpolate(&[0.0, 1.0], &[0.0, 0.35]);
    let backgrounds = Backgrounds::spawn();
    {
        let backgrounds = backgrounds.clone();
        let games = games.clone();
        let selected = selected.clone();
        // Follow the selection: only the highlighted game's background
        // is ever asked for (and only that one image is decoded).
        effect(move || {
            let index = selected.get();
            let want = games
                .get()
                .get(index)
                .and_then(|g| g.background.clone())
                .unwrap_or_default();
            backgrounds.request(want);
        });
    }
    {
        let backgrounds = backgrounds.clone();
        let back_bg = back_bg.clone();
        let front_bg = front_bg.clone();
        let front_op = front_op.clone();
        let back_op = back_op.clone();
        // The encode runs off-thread; hand finished work to the view.
        set_interval(Duration::from_millis(200), move || {
            if let Some(done) = backgrounds.poll() {
                if front_bg.get() != done.cached {
                    log::debug!("background ready: {}", done.cached);
                    let outgoing = front_bg.get();
                    if bg_fade_ms > 0 && !outgoing.is_empty() {
                        // Crossfade: the old art appears on the back
                        // layer at once, then rides down while the new
                        // one rides up; both timings run on the UI
                        // thread over the solid background.
                        back_bg.set(outgoing);
                        back_op.set(1.0);
                        front_bg.set(done.cached);
                        front_op.set(0.0);
                        front_op.timing(1.0, bg_fade_ms as f32, Easing::EaseInOut);
                        back_op.timing(0.0, bg_fade_ms as f32, Easing::EaseInOut);
                    } else {
                        back_bg.set(String::new());
                        back_op.set(0.0);
                        front_bg.set(done.cached);
                        front_op.set(1.0);
                    }
                }
            }
        });
    }

    // The host window only exists to run the app; the launcher window is
    // the surface the user sees. Hiding it keeps the app alive while the
    // overlay shows, and out of the taskbar and Alt+Tab. No tray: the
    // launcher is no background app (escape or the corner X end it).
    spawn(async {
        current_window().hide();
        // Take the foreground for the window, retrying while it
        // comes up (the first instant, the hidden host window is still
        // the visible one).
        force_foreground_async();
    });

    // App-wide keys: the launcher window is the app's only focusable one.
    // (Bound in the root, so they belong to every window, present or not.)
    {
        let games = games.clone();
        let selected = selected.clone();
        on_key("right", move |_| {
            log::debug!("launcher: key right");
            let count = games.get().len();
            if count == 0 {
                return;
            }
            let next = (selected.get() + 1).min(count - 1);
            selected.set(next);
        });
    }
    {
        let selected = selected.clone();
        on_key("left", move |_| {
            log::debug!("launcher: key left");
            let next = selected.get().saturating_sub(1);
            selected.set(next);
        });
    }
    {
        let games = games.clone();
        let selected = selected.clone();
        on_key("down", move |_| {
            log::debug!("launcher: key down");
            let count = games.get().len();
            if count == 0 {
                return;
            }
            let next = (selected.get() + COLS).min(count - 1);
            selected.set(next);
        });
    }
    {
        let games = games.clone();
        let selected = selected.clone();
        on_key("up", move |_| {
            log::debug!("launcher: key up");
            let count = games.get().len();
            if count == 0 {
                return;
            }
            let next = selected.get().saturating_sub(COLS).min(count - 1);
            selected.set(next);
        });
    }
    {
        let games = games.clone();
        let selected = selected.clone();
        on_key("enter", move |_| {
            log::debug!("launcher: key enter");
            let index = selected.get();
            if let Some(game) = games.get().get(index) {
                launch(game);
            }
        });
    }
    on_key("escape", |_| {
        log::debug!("launcher: key escape");
        quit()
    });

    window()
        .id("launcher")
        // A NORMAL window, just without its frame: the Overlay kind is
        // topmost forever (it pinned itself over everything, terminal
        // included) and Windows does not hand it the keyboard when the
        // daemon spawns us in the background. Normal gets the ordinary
        // activation and z-order — taskbar button, Alt+Tab, click to
        // focus — and the frame is dropped with WindowFrameStyle::None.
        .kind(WindowKind::Normal)
        .open(open)
        .attributes({
            let mut attrs = WindowAttributes::default();
            // All four edges: the layer-shell "fullscreen surface" anchor.
            // On Wayland this makes the window a layer surface (Level::Top
            // — the launcher sits under fullscreen games); on Windows it
            // is a hint and the explicit bounds below do the sizing.
            attrs.screen_anchor = Some(Some(WindowAnchor::All));
            // Borderless: no title bar, no resize border (the struct is
            // non-exhaustive: Default plus assignments, the gui's idiom).
            attrs.frame = Some(WindowFrameStyle::None);
            attrs
        })
        .content(move || {
            // Layer-shell anchors size the window on Wayland; platforms
            // without them (Windows) need explicit bounds: cover the
            // primary display, falling back to the first.
            let display = displays()
                .into_iter()
                .find(|d| d.primary)
                .or_else(|| displays().into_iter().next());
            if let Some(d) = display {
                let mut frame = WindowFrame::default();
                frame.x = Some(d.bounds.origin.x);
                frame.y = Some(d.bounds.origin.y);
                frame.width = Some(d.bounds.size.width);
                frame.height = Some(d.bounds.size.height);
                current_window().set_bounds(frame);
            }
            // The daemon spawns us in the background, and Windows keeps
            // the foreground with its spawn context; the focus taker is
            // started from the root (it retries while the window comes
            // up) — nothing to do here.
            fullscreen(
                games.clone(),
                selected.clone(),
                back_bg.clone(),
                front_bg.clone(),
                front_dim,
                back_dim,
            )
        })
}

/// The hwnd the foreground taker is working on (the EnumWindows
/// callback fills it).
static FOREGROUND_TARGET: AtomicIsize = AtomicIsize::new(0);

/// Tries to put one of our windows in the foreground with the keyboard,
/// off the UI thread, retrying for up to ~3 s. A plain
/// `SetForegroundWindow` from a background-spawned process is refused,
/// so each attempt first attaches this thread to the foreground
/// window's input queue (the classic dance), takes the foreground and
/// the caret focus from inside it, and detaches. Returns true once a
/// check confirms we have it; a user click or Alt+Tab wins whenever it
/// happens.
#[cfg(windows)]
fn force_foreground_async() {
    std::thread::spawn(|| {
        let deadline = Instant::now() + Duration::from_millis(3000);
        while Instant::now() < deadline {
            if take_foreground() {
                return;
            }
            std::thread::sleep(Duration::from_millis(120));
        }
    });
}

/// No-op off Windows (the Linux port opens layer surfaces that the
/// compositor focuses per its own keyboard-interactivity mode).
#[cfg(not(windows))]
fn force_foreground_async() {}

/// One attempt; true when one of our visible windows ends up foreground.
#[cfg(windows)]
fn take_foreground() -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetForegroundWindow() -> isize;
        fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
        fn GetCurrentThreadId() -> u32;
        fn AttachThreadInput(a: u32, b: u32, attach: i32) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
        fn SetFocus(hwnd: isize) -> isize;
        fn keybd_event(vk: u8, scan: u8, flags: u32, extra: usize) -> i32;
        fn EnumWindows(
            cb: Option<unsafe extern "system" fn(hwnd: isize, lparam: isize) -> i32>,
            lparam: isize,
        ) -> i32;
        fn IsWindowVisible(hwnd: isize) -> i32;
    }
    unsafe extern "system" fn find(hwnd: isize, _lparam: isize) -> i32 {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == std::process::id() && unsafe { IsWindowVisible(hwnd) } != 0 {
            FOREGROUND_TARGET.store(hwnd, Ordering::SeqCst);
            return 0; // found one, stop enumerating
        }
        1
    }
    unsafe {
        FOREGROUND_TARGET.store(0, Ordering::SeqCst);
        EnumWindows(Some(find), 0);
        let hwnd = FOREGROUND_TARGET.load(Ordering::SeqCst);
        if hwnd == 0 {
            log::debug!("foreground: none of our windows is visible yet");
            return false;
        }
        let fg = GetForegroundWindow();
        if fg == hwnd {
            return true; // already ours
        }
        let fg_thread = if fg != 0 {
            GetWindowThreadProcessId(fg, std::ptr::null_mut())
        } else {
            0
        };
        let me = GetCurrentThreadId();
        let mut attached = false;
        if fg_thread != 0 && fg_thread != me {
            attached = AttachThreadInput(me, fg_thread, 1) != 0;
        }
        // First try the attach dance, then the synthetic Alt: a process
        // "pressing" a modifier key gains the right to take the
        // foreground even from a background spawn.
        let set = SetForegroundWindow(hwnd);
        if GetForegroundWindow() != hwnd {
            keybd_event(0x12, 0, 0, 0); // VK_MENU down
            let set2 = SetForegroundWindow(hwnd);
            keybd_event(0x12, 0, 2, 0); // KEYEVENTF_KEYUP
            log::debug!(
                "foreground: hwnd {hwnd:#x} attach={attached} set={set} alt-set={set2} ok={}",
                GetForegroundWindow() == hwnd
            );
        } else {
            log::debug!("foreground: took hwnd {hwnd:#x} with attach={attached}");
        }
        if attached {
            AttachThreadInput(me, fg_thread, 0);
        }
        SetFocus(hwnd);
        GetForegroundWindow() == hwnd
    }
}

/// The fullscreen view: the highlighted game's art behind the cover
/// grid. The selection stays reactive (tiles watch the signal); the
/// game list itself is a snapshot for the window's lifetime, and the
/// background arrives through the double-buffered layers (filled by
/// the encode worker's poll). The front layer's fade rides the
/// `front_op` animated value; the poll's `bg_fade_ms` times it.
fn fullscreen(
    games: Signal<Vec<Game>>,
    selected: Signal<usize>,
    back_bg: Signal<String>,
    front_bg: Signal<String>,
    front_dim: AnimatedNode,
    back_dim: AnimatedNode,
) -> impl IntoElement + use<> {
    let games_list = games.get();
    let hint = if games_list.is_empty() {
        match games_path() {
            Some(path) => format!("no games yet — add them to {}", path.display()),
            None => "no games yet — games.toml location unknown".to_owned(),
        }
    } else {
        "enter launch \u{b7} arrows move \u{b7} escape leave".to_owned()
    };

    view()
        .size_full()
        .flex_col()
        // The containing block for the absolutely positioned background.
        .relative()
        .bg(move || theme().background)
        // The highlighted game's art behind the covers, double
        // buffered over the solid theme background: both layers'
        // opacities ride component-owned animated nodes, so the old
        // art fades out while the new one fades in at the same rate.
        // An empty layer points at a transparent pixel, costing
        // nothing.
        .child(
            image(move || buffered(back_bg.get()))
                .absolute()
                .size_full()
                .object_fit(ResizeMode::Cover)
                .bind_opacity(&back_dim),
        )
        .child({
            image(move || buffered(front_bg.get()))
                .absolute()
                .size_full()
                .object_fit(ResizeMode::Cover)
                // The fade progress rides the component-owned animated
                // node (0..1 mapped onto the legibility dim).
                .bind_opacity(&front_dim)
        })
        // The drag handle pins to the true top-left; the shelf centers
        // in the space under it.
        .child(
            view()
                .w_full()
                .flex_row()
                .justify_start()
                .px(px(14.0))
                .pt(px(12.0))
                .child(
                    // No title bar means no other way to move the window
                    // on Windows: six dots (2x3, too many to read as an
                    // ellipsis) that drag the whole window (`windowDrag`
                    // routes pointer moves to the platform as a title-bar
                    // drag). The row stacks above the shelf, whose covers
                    // can overflow over it while the window is small.
                    view()
                        .flex_col()
                        .gap(px(3.0))
                        .p(px(6.0))
                        .rounded(px(10.0))
                        .z_index(1)
                        .cursor(Cursor::Grab)
                        .window_drag(true)
                        .children((0..2).map(|_| {
                            view().flex_row().gap(px(3.0)).children((0..3).map(|_| {
                                view()
                                    .w(px(4.0))
                                    .h(px(4.0))
                                    .rounded(px(2.0))
                                    .bg(move || theme().muted_foreground)
                            }))
                        })),
                )
                // Same corner strip as the drag handle, the opposite
                // side: the X the missing title bar would have had. The
                // launcher is no background app, so this (like escape)
                // ends it.
                .child(view().flex_1())
                .child(
                    view()
                        .w(px(24.0))
                        .h(px(24.0))
                        .items_center()
                        .justify_center()
                        .rounded(px(10.0))
                        .z_index(1)
                        .cursor_pointer()
                        .hover(|s| s.bg(move || theme().secondary))
                        .on_press(quit)
                        .child(
                            text("✕")
                                .text_size(px(13.0))
                                .text_color(move || theme().muted_foreground),
                        ),
                ),
        )
        .child(
            view()
                .flex_1()
                .w_full()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(20.0))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .justify_center()
                        .gap(px(26.0))
                        .max_w(px(1560.0))
                        .child(each(
                            selected.into_reactive().map(move |sel| {
                                games_list
                                    .iter()
                                    .enumerate()
                                    .map(|(index, game)| Entry {
                                        game: game.clone(),
                                        selected: index == sel,
                                    })
                                    .collect::<Vec<_>>()
                            }),
                            // The key carries the highlight flag: a row
                            // that keeps its key keeps its nodes (the
                            // filters are build-time state), so moving
                            // the selection swaps two keys and remounts
                            // exactly the two affected covers.
                            |entry| {
                                format!(
                                    "{}{}",
                                    entry.game.title,
                                    if entry.selected { "!" } else { "" }
                                )
                            },
                            |entry, _| {
                                let entry = entry.get();
                                tile(&entry.game, entry.selected)
                            },
                        )),
                )
                .child(
                    text(hint)
                        .text_size(px(12.0))
                        .text_color(move || theme().muted_foreground),
                ),
        )
}

/// One shelf slot: the game plus whether it holds the highlight. `each`
/// diffs on this, so moving the highlight rebuilds exactly the two
/// affected tiles and re-applies their static filters.
#[derive(Clone, PartialEq)]
struct Entry {
    game: Game,
    selected: bool,
}

/// The cover box for the window's size now: about a fifth of the width
/// across, capped by the height so the shelf plus its titles fit, and
/// clamped to sane bounds — the 2:3 cover ratio holds throughout. The
/// style closures call this, so the grid re-lays-out live as the
/// window resizes.
fn cover_size() -> (f32, f32) {
    let win = nsh_core::element::window();
    let w = (win.width.0 * 0.18)
        .min(win.height.0 * 0.30)
        .clamp(140.0, 300.0);
    (w, w * 1.5)
}

/// One cover: the image (or the title as a placeholder) with the title
/// under it, at the standard 2:3 tall game-cover ratio (the box tracks
/// the window size; see [`cover_size`]). The shelf sits
/// on the highlighted game's art, so tiles stay opaque; unselected ones
/// step back with saturation/brightness filters instead of opacity (a
/// translucent tile lets the art bleed through). Filters are build-time
/// state, which is why the shelf rows are `each()`ed on the flag.
fn tile(game: &Game, selected: bool) -> impl IntoElement + use<> {
    view()
        .flex_col()
        .items_center()
        .gap(px(8.0))
        .saturate(if selected { 1.0 } else { 0.5 })
        .brightness(if selected { 1.0 } else { 0.5 })
        .child(
            view()
                .w(move || px(cover_size().0))
                .h(move || px(cover_size().1))
                .rounded(px(14.0))
                // The cover image clips to the rounded box instead of
                // poking square corners past it.
                .overflow_hidden()
                .border_color(move || theme().foreground)
                .border(if selected { px(2.0) } else { px(0.0) })
                .child(match game.cover.clone() {
                    Some(cover) => image(cover)
                        .size_full()
                        .object_fit(ResizeMode::Cover)
                        .into_element(),
                    None => view()
                        .size_full()
                        .items_center()
                        .justify_center()
                        .bg(move || theme().muted_foreground)
                        .child(
                            text(game.title.clone())
                                .text_size(px(18.0))
                                .text_color(move || theme().background),
                        )
                        .into_element(),
                }),
        )
        .child(
            text(game.title.clone())
                .text_size(px(13.0))
                .text_color(move || theme().foreground),
        )
}
