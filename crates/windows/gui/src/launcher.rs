//! mdrv-ds launcher: a fullscreen game-cover overlay driven by the pad.
//!
//! One nsh window of kind [`WindowKind::Overlay`], anchored to all four
//! screen edges (`screenAnchor: "all"`): on Wayland a layer-shell surface
//! (fork layer-shell work), on Windows a plain frameless topmost window.
//! The game list comes from `games.toml` next to the daemon's
//! `config.toml`; every entry shows a cover (or its title as a
//! placeholder) and starts on Enter.
//!
//! Input rides on app-wide [`on_key`] bindings: arrows move the
//! selection, Enter starts the game, Escape leaves. The pad reaches these
//! through the daemon's uinput bridge once that lands; the mouse already
//! works (the overlay window takes the pointer).

use std::path::PathBuf;

use nsh_base::theme;
use nsh_core::desktop::{WindowAnchor, WindowAttributes, WindowFrame, WindowKind, WindowPointerEvents};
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
    // The handle is the presence signal: keep it until the process dies.
    std::mem::forget(handle);
}

/// No-op off Windows (the nav bridge is Windows-side; the Linux port
/// will grow its own summon path).
#[cfg(not(windows))]
pub fn hold_single_instance() {}

/// Reads `games.toml`; an unreadable or invalid file is an empty list
/// (the launcher still opens and says so).
pub fn load_games() -> Vec<Game> {    let Some(path) = games_path() else {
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
fn command_for(game: &Game) -> std::process::Command {
    let mut cmd = std::process::Command::new(&game.exe);
    let dir: Option<PathBuf> = game
        .dir
        .as_deref()
        .map(PathBuf::from)
        .or_else(|| {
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
        Ok(_) => log::info!("launcher: started {}", game.title),
        Err(e) => log::warn!("launcher: {}: {e}", game.title),
    }
    quit();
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
        };
        let cmd = command_for(&g);
        assert_eq!(cmd.get_current_dir(), Some(std::path::Path::new(r"D:\Games\T")));
        // get_args(): program + the two split args
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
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

    // The host window only exists to run the app; the launcher window is
    // the surface the user sees. Hiding it keeps the app alive while the
    // overlay shows, and out of the taskbar and Alt+Tab.
    spawn(async {
        current_window().hide();
    });

    // App-wide keys: the launcher window is the app's only focusable one.
    // (Bound in the root, so they belong to every window, present or not.)
    {
        let games = games.clone();
        let selected = selected.clone();
        on_key("right", move |_| {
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
            let next = selected.get().saturating_sub(1);
            selected.set(next);
        });
    }
    {
        let games = games.clone();
        let selected = selected.clone();
        on_key("down", move |_| {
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
            let index = selected.get();
            if let Some(game) = games.get().get(index) {
                launch(game);
            }
        });
    }
    on_key("escape", |_| quit());

    window()
        .id("launcher")
        .kind(WindowKind::Overlay)
        .open(open)
        // The Overlay kind defaults to click-through and never focused;
        // a launcher is the opposite: it takes the pointer, and it must
        // have the keyboard for the pad's bridged keys. (The struct is
        // non-exhaustive: Default plus assignments, the gui's idiom.)
        .attributes({
            let mut attrs = WindowAttributes::default();
            // All four edges: the layer-shell "fullscreen surface" anchor.
            // Elsewhere it is a hint; the window still covers the screen.
            attrs.screen_anchor = Some(Some(WindowAnchor::All));
            attrs.pointer_events = Some(WindowPointerEvents::Auto);
            attrs.focusable = Some(true);
            attrs.activate = Some(true);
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
            let games = games.get();
            let selected = selected.get();
            fullscreen(games, selected)
        })
}

/// The fullscreen view: the cover grid over the theme's background.
fn fullscreen(games: Vec<Game>, selected: usize) -> impl IntoElement + use<> {
    let hint = if games.is_empty() {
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
        .items_center()
        .justify_center()
        .gap(px(20.0))
        .bg(move || theme().background)
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .justify_center()
                .gap(px(26.0))
                .max_w(px(1560.0))
                .children(games.iter().enumerate().map(|(index, game)| {
                    tile(game, index == selected, std::path::Path::new(&game.exe).exists())
                })),
        )
        .child(
            text(hint)
                .text_size(px(12.0))
                .text_color(move || theme().muted_foreground),
        )
}

/// One cover: the image (or the title as a placeholder) with the title
/// under it. Unselected covers sit back; an uninstalled game dims
/// further but stays navigable (old games.toml's dimmed-card design).
fn tile(game: &Game, selected: bool, installed: bool) -> impl IntoElement + use<> {
    view()
        .flex_col()
        .items_center()
        .gap(px(8.0))
        .opacity(move || match (selected, installed) {
            (true, true) => 1.0,
            (true, false) => 0.55,
            (false, _) => 0.3,
        })
        .child(
            view()
                .w(px(340.0))
                .h(px(192.0))
                .rounded(px(14.0))
                .border_color(move || theme().foreground)
                .border(if selected { px(2.0) } else { px(0.0) })
                .child(match game.cover.clone() {
                    Some(cover) => image(cover).size_full().object_fit(ResizeMode::Cover).into_element(),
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
