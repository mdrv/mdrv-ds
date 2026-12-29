//! mdrv-ds GUI: tray-resident dashboard for the mdrv-ds daemon.
//!
//! The window is the dashboard: a strip of six screens (Now, Audio,
//! Chords, Input, Pads, System) that a pad, the keyboard and the pointer
//! all drive (the design is `docs/gui-gamepad-design.md`). A screen
//! that does not fit the window scrolls, and a footer names the
//! keys of the moment. The kit crate (`mdrv-ds-kit`) holds the
//! navigation (the focus the dashboard keeps; the engine's own focus
//! stays out of it) and the styled widgets; `screens.rs` the screens,
//! `sheets.rs` the panels over them, `legend.rs` the chord legend's
//! card, `osk.rs` the on-screen keyboard (its window, its own focus
//! ring, and the sink that types into whatever window the desktop has
//! in focus), and `ui.rs` what they share and the bridge from the pad.
//!
//! A std::thread owns the blocking pipe I/O (`\\.\pipe\mdrv-ds`, JSON
//! lines v2) and writes into a `Cell`; a 16 ms tick carries the cell
//! onto the signals, so no signal is ever touched off the engine's
//! thread. The daemon reads P1's buttons while this window has the
//! focus and posts them as `nav` events (never as synthesized keys).
//!
//! Knobs marked LIVE are applied by the daemon within ~2 s of the
//! reload command (the routing loop / BT sink re-read config.toml per
//! cycle, and a chord edit rebuilds the chord engine in place).
//! Structural knobs (forward_device, buffer_ms, bitrate) need a
//! daemon restart - this UI never pretends otherwise: the daemon's
//! reload reply lists them under `pending`, and the line above the
//! footer says "restart the daemon for: ...".

use mdrv_ds_kit::nav;
use mdrv_ds_kit::theme::{card_bg, card_border, hover_bg};
use mdrv_ds_kit::widgets;
use nsh_core::desktop::{TrayTitleRun, WindowAttributes, WindowFrameStyle, WindowKind};
use nsh_core::element::ImageSrc;
use nsh_core::element::desktop::{
    MenuItem, WindowRef, current_window, quit, set_tray, tray, window,
};
use nsh_core::geometry::{Points, Size};
use nsh_core::prelude::*;
use serde::Deserialize;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use toml_edit::DocumentMut;

pub mod background;
pub mod launcher;
mod legend;
pub mod notice;
pub mod osk;
mod screens;
mod sheets;
pub mod toast;
mod ui;
pub mod volume_card;

pub const PIPE_NAME: &str = "\\\\.\\pipe\\mdrv-ds";
pub const PROTO: u32 = 2;

/// Buttons the chord engine can bind (see docs/30 + config.toml).
pub const CHORD_BUTTONS: [&str; 13] = [
    "south", "east", "west", "north", "l1", "r1", "l2", "r2", "l3", "r3", "share", "options",
    "touchpad",
];

// ------------------------------------------------------------- wire

/// Mirror of the daemon's `mdrv_ds::pipe::Status` (protocol v2).
#[derive(Deserialize, Clone, Default, PartialEq)]
pub struct Status {
    pub pad: bool,
    #[serde(default)]
    pub transport: String,
    /// Model of the primary (P1) pad: "dualsense" | "dualshock4" | "".
    #[serde(default)]
    pub model: String,
    pub jack: bool,
    #[serde(default)]
    pub route: String,
    pub bt_volume: u8,
    pub usb_volume: u8,
    pub forward: bool,
    #[serde(default)]
    pub forward_device: String,
    pub haptics: bool,
    pub haptic_gain: f32,
    pub config_valid: bool,
    #[serde(default)]
    pub config_error: String,
    /// Battery percent as last reported by the pad (None = unknown).
    #[serde(default)]
    pub battery: Option<u8>,
    /// "charging" | "discharging" | "full" | "not-charging" | "unknown".
    #[serde(default)]
    pub charging: Option<String>,
    /// "relative" | "absolute" touchpad-as-mouse style (restart-only).
    #[serde(default)]
    pub touch_mode: String,
    /// Bumped by the daemon on every Share-button screenshot.
    #[serde(default)]
    pub shot_seq: u64,
    /// Where the last shot was saved ("" = none yet).
    #[serde(default)]
    pub shot_path: String,
    /// Why the last shot failed ("" = ok).
    #[serde(default)]
    pub shot_err: String,
    /// Bumped by the daemon on every master-volume change (step, mute).
    #[serde(default)]
    pub volume_seq: u64,
    /// Master volume, percent 0-100.
    #[serde(default)]
    pub volume: u8,
    /// Master mute state.
    #[serde(default)]
    pub muted: bool,
    /// Every connected pad, in player order (index 0 = P1).
    #[serde(default)]
    pub pads: Vec<PadSnapshot>,
    /// What this daemon can do beyond the base ("pad": the pad-* commands,
    /// see `docs/pads-panel-plan.md`).
    #[serde(default)]
    pub caps: Vec<String>,
    /// Runtime-ignored pad identities (soft-disconnected USB pads).
    #[serde(default)]
    pub ignored_pads: Vec<String>,
    /// The daemon's logon task is registered (Task Scheduler).
    #[serde(default)]
    pub autostart: bool,
    /// The GUI's logon task is registered too; false when the GUI exe
    /// was missing beside the daemon when the task was written.
    #[serde(default)]
    pub autostart_gui: bool,
}

/// Mirror of the daemon's `pipe::PadSnapshot` (protocol v2): one live
/// pad with its stable identity and player flag.
#[derive(Deserialize, Clone, Default, PartialEq)]
pub struct PadSnapshot {
    /// HID serial, or the transport-stable path instance when the pad
    /// exposes no serial. The key [pads].p1 is matched against.
    #[serde(default)]
    pub identity: String,
    /// "dualsense" | "dualshock4".
    #[serde(default)]
    pub model: String,
    /// "usb" | "bt".
    #[serde(default)]
    pub transport: String,
    #[serde(default)]
    pub battery: Option<u8>,
    #[serde(default)]
    pub charging: Option<String>,
    /// True for the player-order head (exactly one pad carries it).
    #[serde(default)]
    pub p1: bool,
    /// Its light's preset ("" = auto), and what it is called here.
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub name: String,
    /// True while the pad is in the runtime ignore set (not live).
    #[serde(default)]
    pub ignored: bool,
    /// True while an identify pulse is running.
    #[serde(default)]
    pub identifying: bool,
    /// LED brightness 0-2 (DualSense small LEDs); absent on older
    /// daemons.
    #[serde(default)]
    pub brightness: Option<u8>,
    /// Player-LED pattern: -1 = auto, 0-7 explicit; absent on older
    /// daemons.
    #[serde(default)]
    pub pattern: Option<i8>,
}

#[derive(Deserialize)]
struct Pushed {
    event: String,
    #[serde(default)]
    status: Option<Status>,
    #[serde(default)]
    log: Option<Vec<String>>,
    #[serde(default)]
    ok: Option<bool>,
    #[serde(default)]
    applied: Option<Vec<String>>,
    #[serde(default)]
    pending: Option<Vec<String>>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    msg: Option<String>,
    /// Error detail code (e.g. "pad-not-live") and the pad a reply names.
    #[serde(default)]
    what: Option<String>,
    #[serde(default)]
    pad: Option<String>,
    /// An `autostart` reply's new state.
    #[serde(default)]
    on: Option<bool>,
    /// A `nav` event's key, as the daemon codes it (`dashnav::NavKey`).
    #[serde(default)]
    k: Option<String>,
    /// A `notify` event's popup text and kind ("ok", "warn", "info").
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    detail: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    /// How long a notice stays visible (`[notify].hold_ms`).
    #[serde(default)]
    hold_ms: Option<u32>,
    /// A `legend` event's rows: `[button, what]` pairs.
    #[serde(default)]
    rows: Option<Vec<Vec<String>>>,
}

/// Everything the tick syncs. The pipe thread produces, the engine's
/// thread consumes; short locks only. `cfg_msg` is written by threads a
/// control started (config file I/O), `nav_wanted` by the engine's
/// thread (the pipe thread sends it when it connects).
#[derive(Default)]
struct Cell {
    status: Status,
    log: String,
    connected: bool,
    reload_msg: String,
    cfg_msg: String,
    /// The pad's keys, waiting for the tick (bounded: a tick always
    /// drains them, so more than a few means no one is reading).
    nav: VecDeque<String>,
    /// Bumped by every `toggle` event (the `mdrv:dashboard` chord).
    toggle: u64,
    /// Bumped by every `keyboard` event (the `mdrv:keyboard` chord).
    osk: u64,
    /// Whether the keyboard window is up now (the engine's thread
    /// keeps it fresh through `osk::set_open`): a late connect sends
    /// `osk-on` for it, like `nav-on` for the focus.
    kb_open: bool,
    /// Whether the dashboard window has the focus now: the pad drives it
    /// only then (`nav-on` / `nav-off`).
    nav_wanted: bool,
    /// The legend card's shows and closes, waiting for the tick
    /// (bounded like the pad's keys).
    legend: VecDeque<LegendMsg>,
}

/// A `legend` / `legend-close` event, waiting for the tick: the card's
/// window is driven from the engine's thread, the pipe thread only
/// posts. `Show` carries the moment it arrived — the safety timer runs
/// from it, so a daemon that dies mid-legend cannot leave the card up.
#[derive(Debug)]
enum LegendMsg {
    Show {
        rows: Vec<(String, String)>,
        hold_ms: u32,
        at: Instant,
    },
    Close,
}

/// UI -> pipe-thread command queue. Never fails and survives
/// reconnects (unlike an mpsc whose Receiver dies with a session).
type CmdQ = Arc<Mutex<VecDeque<Cmd>>>;
type CellRef = Arc<Mutex<Cell>>;

enum Cmd {
    Reload,
    /// The dashboard took (`true`) or lost the focus: P1's buttons drive
    /// it only while it has them.
    Nav(bool),
    /// The keyboard opened (`true`) or closed: the daemon forwards the
    /// pad's keys while the dashboard is in front — or while the
    /// keyboard is up, which owns them then.
    Osk(bool),
    /// A screenshot, the way PS + Share takes one.
    Shot,
    /// Register (`true`) or remove (`false`) the logon tasks: the
    /// daemon's always, this app's when its exe is beside it.
    Autostart(bool),
    /// Something done to one pad (`pad-<verb>`), with a value when it
    /// takes one.
    Pad {
        verb: &'static str,
        pad: String,
        value: String,
    },
}

#[native_module("mdrv-ds/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

// ------------------------------------------------- config editing

/// Parses `src` as a full TOML document. `None` if the document itself
/// does not parse (the GUI then refuses to write rather than mangling
/// a broken file).
fn toml_doc(src: &str) -> Option<DocumentMut> {
    src.parse::<DocumentMut>().ok()
}

/// Parses `value` (a raw TOML literal: `35`, `'auto'`, `true`, `1.0`,
/// `[1, 2]`) into a `toml_edit` item. `None` on anything that is not a
/// single well-formed TOML value (junk or newlines included).
fn toml_value(value: &str) -> Option<toml_edit::Item> {
    let frag = format!("__v = {value}").parse::<DocumentMut>().ok()?;
    Some(frag["__v"].clone())
}

fn decor_text(r: Option<&toml_edit::RawString>) -> String {
    r.and_then(|s| s.as_str()).unwrap_or("").to_owned()
}

/// Replaces `key` inside `[section]`, keeping every other key, all
/// comments and formatting (toml_edit is format-preserving). The old
/// value's inline decor is carried onto the new value, so a trailing
/// comment like `volume = 30 # mixer note` survives the edit. `None`
/// if the section or the key is missing.
fn set_toml_key(src: &str, section: &str, key: &str, value: &str) -> Option<String> {
    let mut doc = toml_doc(src)?;
    let mut fresh = toml_value(value)?;
    let tbl = doc.get_mut(section)?.as_table_mut()?;
    let slot = tbl.get_mut(key)?;
    let (prefix, suffix) = match slot.as_value() {
        Some(v) => (
            decor_text(v.decor().prefix()),
            decor_text(v.decor().suffix()),
        ),
        None => (String::new(), String::new()),
    };
    if let toml_edit::Item::Value(v) = &mut fresh {
        v.decor_mut().set_prefix(if prefix.is_empty() {
            " "
        } else {
            prefix.as_str()
        });
        v.decor_mut().set_suffix(suffix.as_str());
    }
    *slot = fresh;
    Some(doc.to_string())
}

/// Like `set_toml_key`, but appends the key at the end of `[section]`
/// when it is missing (knobs and chord bindings may be absent
/// entirely). A section absent from the file is created at the end
/// (`[pads]` first appears on the first Make-P1 click). `None` only
/// when the file does not parse or the value is not valid TOML.
fn upsert_toml_key(src: &str, section: &str, key: &str, value: &str) -> Option<String> {
    if let Some(out) = set_toml_key(src, section, key, value) {
        return Some(out);
    }
    let mut doc = toml_doc(src)?;
    let fresh = toml_value(value)?;
    match doc.get_mut(section).and_then(|i| i.as_table_mut()) {
        Some(tbl) => {
            tbl.insert(key, fresh);
        }
        None => {
            let mut tbl = toml_edit::Table::new();
            tbl.insert(key, fresh);
            doc.insert(section, toml_edit::Item::Table(tbl));
        }
    }
    Some(doc.to_string())
}

/// Removes `key` from `[section]`. `None` if the key was not there
/// (idempotent for the caller: Either-Ok-or-leave-it).
fn delete_toml_key(src: &str, section: &str, key: &str) -> Option<String> {
    let mut doc = toml_doc(src)?;
    let tbl = doc.get_mut(section)?.as_table_mut()?;
    if tbl.remove(key).is_none() {
        return None;
    }
    Some(doc.to_string())
}

/// Parses the `[chords]` section: every `key = 'value'` string binding.
fn read_chords(src: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut in_section = false;
    for line in src.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            in_section = t[1..t.len() - 1].trim() == "chords";
            continue;
        }
        if in_section && !t.starts_with('#') {
            if let Some(eq) = t.find('=') {
                let key = t[..eq].trim().to_owned();
                let rest = t[eq + 1..].trim();
                let val = if let Some(quoted) = rest.strip_prefix('\'') {
                    match quoted.find('\'') {
                        Some(end) => quoted[..end].to_owned(),
                        None => continue,
                    }
                } else {
                    match rest.find(" #") {
                        Some(hash) => rest[..hash].trim().to_owned(),
                        None => rest.to_owned(),
                    }
                };
                if !key.is_empty() && !val.is_empty() {
                    out.push((key, val));
                }
            }
        }
    }
    out
}

fn config_path() -> Option<PathBuf> {
    // The daemon's config home (~/.config/mdrv-ds, the XDG spot);
    // %APPDATA%\mdrv-ds is the legacy location, kept for reads only.
    let root = if cfg!(target_os = "windows") {
        std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(".config"))?
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?
    };
    let modern = root.join("mdrv-ds").join("config.toml");
    if modern.exists() {
        return Some(modern);
    }
    if cfg!(target_os = "windows") {
        if let Some(base) = std::env::var_os("APPDATA") {
            let legacy = PathBuf::from(base).join("mdrv-ds").join("config.toml");
            if legacy.exists() {
                return Some(legacy);
            }
        }
    }
    Some(modern)
}

/// Path of the daily backup `edit_and_reload` keeps before overwriting.
fn config_backup_path() -> Option<PathBuf> {
    config_path().map(|p| p.with_extension("toml.bak"))
}

/// Writes `next` without ever exposing a half-written file (the daemon
/// polls config.toml every 2 s): copy the last good file to
/// `config.toml.bak`, then temp file + rename over the target.
fn write_config_atomic(p: &std::path::Path, next: &str) -> std::io::Result<()> {
    let bak = config_backup_path().unwrap_or_else(|| p.with_extension("toml.bak"));
    let _ = std::fs::copy(p, &bak);
    let tmp = p.with_extension("toml.tmp~");
    std::fs::write(&tmp, next)?;
    std::fs::rename(&tmp, p)
}

/// Writes the edit (a key absent from the file is inserted at its
/// value — absent means "at the default"), then queues a `reload` so
/// the daemon applies the live subset within ~2 s. Returns an error
/// string for the feedback line ("" on success).
fn edit_and_reload(section: &str, key: &str, value: &str, cmds: &CmdQ) -> String {
    let Some(p) = config_path() else {
        return "config: APPDATA unknown".into();
    };
    let Ok(src) = std::fs::read_to_string(&p) else {
        return "config: cannot read".into();
    };
    let Some(next) = upsert_toml_key(&src, section, key, value) else {
        return "config: cannot parse config.toml (file format changed?)".into();
    };
    if write_config_atomic(&p, &next).is_err() {
        return "config: cannot write".into();
    }
    cmds.lock().unwrap().push_back(Cmd::Reload);
    String::new()
}

/// Sets (`Some`) or removes (`None`) a chord binding, then queues
/// reload. The daemon reloads chords live; older builds only pick them
/// up on restart, hence the hint in the message.
/// Reads [capture].toast_opacity (percent). 50 when absent, out of
/// range or the section itself is missing.
fn read_capture_toast_opacity(src: &str) -> u8 {
    let Some(doc) = toml_doc(src) else {
        return 50;
    };
    doc.get("capture")
        .and_then(|c| c.get("toast_opacity"))
        .and_then(|v| v.as_integer())
        .map(|v| v.clamp(0, 100) as u8)
        .unwrap_or(50)
}

/// Reads [capture].toast_pos ("top|bottom" x "left|center|right").
/// "top-left" when absent.
fn read_capture_toast_pos(src: &str) -> String {
    let Some(doc) = toml_doc(src) else {
        return "top-left".into();
    };
    doc.get("capture")
        .and_then(|c| c.get("toast_pos"))
        .and_then(|v| v.as_str())
        .unwrap_or("top-left")
        .to_owned()
}

/// Reads [ps].mode ("pass"/"swallow"). "pass" when absent.
fn read_ps_mode(src: &str) -> String {
    let Some(doc) = toml_doc(src) else {
        return "pass".into();
    };
    doc.get("ps")
        .and_then(|c| c.get("mode"))
        .and_then(|v| v.as_str())
        .unwrap_or("pass")
        .to_owned()
}

/// Kill the daemon and relaunch the installed copy (the same exe
/// the ps1 daemon-start uses). The GUI's pipe loop reconnects on
/// its own (~2 s cadence), so the status page recovers by itself.
fn restart_daemon() -> Result<(), String> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    use std::os::windows::process::CommandExt;
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("mdrv-ds-daemon.exe")))
        .filter(|p| p.exists())
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA").map(|l| {
                std::path::PathBuf::from(l)
                    .join("mdrv-ds")
                    .join("mdrv-ds-daemon.exe")
            })
        })
        .filter(|p| p.exists());
    let Some(exe) = exe else {
        return Err(
            "mdrv-ds-daemon.exe not found next to the GUI or in %LOCALAPPDATA%\\mdrv-ds".to_owned(),
        );
    };
    let _ = std::process::Command::new("taskkill")
        .args(["/IM", "mdrv-ds-daemon.exe", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    std::thread::sleep(Duration::from_millis(800));
    std::process::Command::new(&exe)
        .args(["daemon", "--detach"])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("spawn failed: {e}"))?;
    Ok(())
}

/// Writes a [capture] toast key and asks the daemon to re-read the
/// config. `None` value resets to the default. The [capture] section
/// is created when the config does not have one yet. Returns a status
/// line for the tab's message strip.
fn toast_set_and_reload(key: &str, value: Option<&str>, cmds: &CmdQ) -> String {
    let Some(p) = config_path() else {
        return "config: APPDATA unknown".into();
    };
    let Ok(src) = std::fs::read_to_string(&p) else {
        return "config: cannot read".into();
    };
    let (raw, echo) = match (key, value) {
        (_, None) => (
            match key {
                "toast_pos" => "'top-left'".to_owned(),
                _ => "50".to_owned(),
            },
            "default".to_owned(),
        ),
        ("toast_opacity", Some(v)) => match v.trim().parse::<u8>() {
            Ok(n) => (format!("{}", n.min(100)), format!("{}%", n.min(100))),
            Err(_) => return "opacity: use a percent, 0-100".into(),
        },
        ("toast_pos", Some(v)) => {
            let t = v.trim().to_ascii_lowercase();
            let t = t.replace(['_', ' '], "-");
            let known = [
                "top-left",
                "top-center",
                "top-right",
                "bottom-left",
                "bottom-center",
                "bottom-right",
            ];
            if !known.contains(&t.as_str()) {
                return "position: top|bottom + left|center|right".into();
            }
            (format!("'{t}'"), t)
        }
        _ => return format!("capture: unknown key {key}"),
    };
    // The live config may predate [capture]: append the section at the
    // end (valid TOML only when nothing follows it - appending last is
    // always safe) before upserting the key.
    let mut src = src;
    if !src.contains("[capture]") {
        if !src.ends_with('\n') {
            src.push('\n');
        }
        src.push_str("\n[capture]\n");
    }
    let Some(next) = upsert_toml_key(&src, "capture", key, &raw) else {
        return "config: [capture] section failed".into();
    };
    if write_config_atomic(&p, &next).is_err() {
        return "config: cannot write".into();
    }
    cmds.lock().unwrap().push_back(Cmd::Reload);
    format!("{key} = {echo} (live)")
}

/// Writes [chords].trigger_threshold and reloads the daemon chords live.
fn threshold_set_and_reload(val: &str, cmds: &CmdQ) -> String {
    let Ok(pct) = val.parse::<u8>() else {
        return "threshold: need a percent 1-100".into();
    };
    if !(1..=100).contains(&pct) {
        return "threshold: need a percent 1-100".into();
    }
    let Some(p) = config_path() else {
        return "config: APPDATA unknown".into();
    };
    let Ok(src) = std::fs::read_to_string(&p) else {
        return "config: cannot read".into();
    };
    let mut src = src;
    if !src.contains("[chords]") {
        if !src.ends_with('\n') {
            src.push('\n');
        }
        src.push_str("\n[chords]\n");
    }
    let Some(next) = upsert_toml_key(&src, "chords", "trigger_threshold", &pct.to_string()) else {
        return "config: [chords] section failed".into();
    };
    if write_config_atomic(&p, &next).is_err() {
        return "config: cannot write".into();
    }
    cmds.lock().unwrap().push_back(Cmd::Reload);
    format!("chord trigger threshold = {pct}% (live)")
}

fn chord_set_and_reload(button: &str, action: Option<&str>, cmds: &CmdQ) -> String {
    let Some(p) = config_path() else {
        return "config: APPDATA unknown".into();
    };
    let Ok(src) = std::fs::read_to_string(&p) else {
        return "config: cannot read".into();
    };
    let next = match action {
        None => delete_toml_key(&src, "chords", button),
        Some(a) => {
            if a.contains('\'') {
                return "action: no single quotes allowed".into();
            }
            upsert_toml_key(&src, "chords", button, &format!("'{a}'"))
        }
    };
    let Some(next) = next else {
        return "config: no [chords] section".into();
    };
    if write_config_atomic(&p, &next).is_err() {
        return "config: cannot write".into();
    }
    cmds.lock().unwrap().push_back(Cmd::Reload);
    let what = action
        .map(|a| a.to_owned())
        .unwrap_or_else(|| "(unbound)".into());
    format!("chord {button} = {what} (live)")
}

// --------------------------------------------------- pipe client

// The GUI polls the pipe the way the daemon's session_loop does: a
// blocking read would park the pipe's file object and stall the
// command writes that share it.
unsafe extern "system" {
    fn PeekNamedPipe(
        handle: *mut core::ffi::c_void,
        buf: *mut u8,
        len: u32,
        read: *mut u32,
        avail: *mut u32,
        left: *mut u32,
    ) -> i32;
}

/// The wire form of a queued command.
fn cmd_line(cmd: &Cmd) -> String {
    match cmd {
        Cmd::Reload => format!("{{\"v\":{PROTO},\"cmd\":\"reload\"}}"),
        Cmd::Shot => format!("{{\"v\":{PROTO},\"cmd\":\"shot\"}}"),
        Cmd::Autostart(on) => format!(
            "{{\"v\":{PROTO},\"cmd\":\"autostart\",\"value\":\"{}\"}}",
            if *on { "on" } else { "off" }
        ),
        Cmd::Nav(true) => format!("{{\"v\":{PROTO},\"cmd\":\"nav-on\"}}"),
        Cmd::Nav(false) => format!("{{\"v\":{PROTO},\"cmd\":\"nav-off\"}}"),
        Cmd::Osk(true) => format!("{{\"v\":{PROTO},\"cmd\":\"osk-on\"}}"),
        Cmd::Osk(false) => format!("{{\"v\":{PROTO},\"cmd\":\"osk-off\"}}"),
        Cmd::Pad { verb, pad, value } => format!(
            "{{\"v\":{PROTO},\"cmd\":\"pad-{verb}\",\"pad\":{},\"value\":{}}}",
            serde_json::to_string(&pad).unwrap_or_default(),
            serde_json::to_string(&value).unwrap_or_default()
        ),
    }
}

fn pipe_loop(cell: CellRef, cmds: CmdQ) {
    loop {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(PIPE_NAME);
        let Ok(mut file) = file else {
            let mut c = cell.lock().unwrap();
            c.connected = false;
            drop(c);
            std::thread::sleep(Duration::from_secs(2));
            continue;
        };
        cell.lock().unwrap().connected = true;
        // Ask for the current status right away: the daemon pushes only
        // on change, so without this a late joiner shows defaults
        // ("Config invalid", 0% volumes) until something changes. And
        // say where the focus is: the daemon's flag starts clear, so a
        // daemon that restarted would not know the pad is the dashboard's.
        // The keyboard's state rides along: a GUI started with
        // `--keyboard` is keyboard-only, and the daemon would not
        // forward its keys without the flag.
        if let Ok(mut w0) = file.try_clone() {
            let nav = if cell.lock().unwrap().nav_wanted {
                "nav-on"
            } else {
                "nav-off"
            };
            let mut line = format!(
                "{{\"v\":{PROTO},\"cmd\":\"get-status\"}}\n{{\"v\":{PROTO},\"cmd\":\"{nav}\"}}"
            );
            if cell.lock().unwrap().kb_open {
                line.push_str(&format!("\n{{\"v\":{PROTO},\"cmd\":\"osk-on\"}}"));
            }
            let _ = writeln!(w0, "{line}").and_then(|_| w0.flush());
        }
        // One thread does all of the pipe's I/O, and a write never
        // runs while a read is in flight. Duplicated handles share
        // one file object, and a synchronous read on it parks the
        // object until data arrives: a write issued then waits behind
        // it, so a command would go out only when a push happened to
        // arrive — on a quiet dashboard, never. The daemon avoids the
        // same trap by peeking before it reads (its session_loop
        // documents the deadlock); this side now does too.
        let Ok(mut writer) = file.try_clone() else {
            cell.lock().unwrap().connected = false;
            std::thread::sleep(Duration::from_secs(1));
            continue;
        };
        // The daemon bumps shot_seq on every Share-button shot; 0 is
        // "no shot yet", so a fresh daemon's first shot (seq 1) always
        // differs from the tracker no matter where it restarts from.
        let mut last_shot = 0u64;
        let mut last_vol_seq = 0u64;
        let mut acc: Vec<u8> = Vec::new();
        let mut buf = [0u8; 4096];
        'io: loop {
            // Commands go out first: they must not wait on a push
            // that may never come. Draining the queue on each pass
            // keeps the tick cadence: the daemon learns that the
            // focus moved before the next key of the pad is read.
            loop {
                let line = {
                    let mut q = cmds.lock().unwrap();
                    match q.pop_front() {
                        Some(cmd) => cmd_line(&cmd),
                        None => break,
                    }
                };
                if writeln!(writer, "{line}")
                    .and_then(|_| writer.flush())
                    .is_err()
                {
                    break 'io;
                }
            }
            // Incoming: only what has already arrived, never a blind
            // blocking read.
            let mut avail = 0u32;
            let ok = unsafe {
                PeekNamedPipe(
                    file.as_raw_handle(),
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    &mut avail,
                    std::ptr::null_mut(),
                )
            } == 1;
            if !ok {
                break 'io; // client gone / broken pipe
            }
            if avail == 0 {
                std::thread::sleep(Duration::from_millis(16));
                continue;
            }
            let want = avail.min(buf.len() as u32) as usize;
            let n = file.read(&mut buf[..want]).unwrap_or(0);
            if n == 0 {
                break 'io;
            }
            acc.extend_from_slice(&buf[..n]);
            while let Some(pos) = acc.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = acc.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&line[..line.len() - 1]);
                if line.trim().is_empty() {
                    continue;
                }
                let Ok(p) = serde_json::from_str::<Pushed>(&line) else {
                    continue;
                };
                let mut c = cell.lock().unwrap();
                match p.event.as_str() {
                    "status" => {
                        if let Some(s) = p.status {
                            if s.shot_seq != 0 && s.shot_seq != last_shot {
                                last_shot = s.shot_seq;
                                let name = std::path::Path::new(&s.shot_path)
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| s.shot_path.clone());
                                let ok = s.shot_err.is_empty();
                                // Native overlay toast: its own thread, its
                                // own window; the GUI keeps scrolling either
                                // way. Opacity + position come from the
                                // config's [capture] section, read per shot
                                // so edits apply to the very next shot.
                                let cfg_src =
                                    config_path().and_then(|p| std::fs::read_to_string(p).ok());
                                let pct = cfg_src
                                    .as_deref()
                                    .map(read_capture_toast_opacity)
                                    .unwrap_or(50);
                                let pos = cfg_src
                                    .as_deref()
                                    .map(read_capture_toast_pos)
                                    .unwrap_or_else(|| "top-left".to_owned());
                                let alpha0 = ((pct as u32) * 255 / 100) as u8;
                                toast::show(
                                    ok,
                                    if ok { name } else { s.shot_err.clone() },
                                    alpha0,
                                    pos,
                                );
                            }
                            // Master-volume card: the daemon bumps
                            // volume_seq on every step (even no-op steps
                            // at the 0/100 boundary), so the card re-shows
                            // while a trigger is held.
                            if s.volume_seq != 0 && s.volume_seq != last_vol_seq {
                                last_vol_seq = s.volume_seq;
                                let vpos = config_path()
                                    .and_then(|p| std::fs::read_to_string(p).ok())
                                    .as_deref()
                                    .map(read_capture_toast_pos)
                                    .unwrap_or_else(|| "top-left".to_owned());
                                volume_card::show(s.volume, s.muted, vpos);
                            }
                            c.status = s;
                        }
                        if let Some(log) = p.log {
                            c.log = log.join("\n");
                        }
                    }
                    "reload" => {
                        let applied = p.applied.unwrap_or_default();
                        let pending = p.pending.unwrap_or_default();
                        c.reload_msg = if p.ok == Some(false) {
                            format!("reload failed: {}", p.error.unwrap_or_default())
                        } else if applied.is_empty() && pending.is_empty() {
                            "reloaded: nothing changed".to_owned()
                        } else if pending.is_empty() {
                            format!("applied: {}", applied.join(", "))
                        } else if applied.is_empty() {
                            format!("restart the daemon for: {}", pending.join(", "))
                        } else {
                            format!(
                                "applied: {}; restart the daemon for: {}",
                                applied.join(", "),
                                pending.join(", ")
                            )
                        };
                    }
                    "error" => {
                        let detail = match p.what.as_deref() {
                            Some("pad-not-live") => "that pad is no longer connected".to_owned(),
                            _ => p.msg.unwrap_or_default(),
                        };
                        c.reload_msg = format!("error: {detail}");
                    }
                    // The logon tasks were written or removed; the fresh
                    // status that follows carries the new flags.
                    "autostart" => {
                        if p.ok == Some(true) {
                            c.reload_msg = if p.on == Some(true) {
                                "starts at sign-in".to_owned()
                            } else {
                                "won't start at sign-in".to_owned()
                            };
                        }
                    }
                    ev if ev.starts_with("pad-") => {
                        if p.ok == Some(true) {
                            let verb = ev.trim_start_matches("pad-");
                            c.reload_msg = match verb {
                                "disconnect" => "pad disconnected".to_owned(),
                                "enable" => "pad enabled".to_owned(),
                                "identify" => "pad light blinking".to_owned(),
                                "rumble" => "pad rumbling".to_owned(),
                                "color" => "pad light updated".to_owned(),
                                "name" => "pad name updated".to_owned(),
                                "brightness" => "pad brightness updated".to_owned(),
                                "pattern" => "pad player LEDs updated".to_owned(),
                                other => format!("pad {other} ok"),
                            };
                        }
                    }
                    // The pad's keys (P1's, while this window has the focus).
                    "nav" => {
                        if let Some(k) = p.k {
                            if c.nav.len() < 32 {
                                c.nav.push_back(k);
                            }
                        }
                    }
                    // A chord's state-change popup (touchpad mouse, pin,
                    // launcher, DanteTL): native card, even with the
                    // dashboard hidden.
                    "notify" => {
                        let cfg_src = config_path().and_then(|p| std::fs::read_to_string(p).ok());
                        let pct = cfg_src
                            .as_deref()
                            .map(read_capture_toast_opacity)
                            .unwrap_or(50);
                        let pos = cfg_src
                            .as_deref()
                            .map(read_capture_toast_pos)
                            .unwrap_or_else(|| "top-left".to_owned());
                        let alpha0 = ((pct as u32) * 255 / 100).max(24) as u8;
                        notice::show(
                            p.title.unwrap_or_default(),
                            p.detail.unwrap_or_default(),
                            p.kind.unwrap_or_else(|| "info".to_owned()),
                            alpha0,
                            pos,
                            p.hold_ms.unwrap_or(2400),
                        );
                    }
                    // The `mdrv:dashboard` chord: show the window, or hide it.
                    "toggle" => c.toggle += 1,
                    // The `mdrv:keyboard` chord: the keyboard window goes
                    // up, or down (the tick turns the counter into
                    // `osk::set_open`).
                    "keyboard" => c.osk += 1,
                    // The `mdrv:legend` chord: the card goes up (its
                    // window is topmost and never takes the focus). The
                    // bounds keep the queue short (a tick always drains
                    // it, so more than a few means no one is reading).
                    "legend" if c.legend.len() < 8 => {
                        let (rows, hold_ms) = legend::legend_from_wire(p.rows, p.hold_ms);
                        c.legend.push_back(LegendMsg::Show {
                            rows,
                            hold_ms,
                            at: Instant::now(),
                        });
                    }
                    // The daemon put the card away (a button that was
                    // not held went down, or the hold ran out).
                    "legend-close" if c.legend.len() < 8 => {
                        c.legend.push_back(LegendMsg::Close);
                    }
                    _ => {}
                }
            }
            if acc.len() > 64 * 1024 {
                break 'io; // runaway line, drop the connection
            }
        }
        cell.lock().unwrap().connected = false;
        std::thread::sleep(Duration::from_secs(1));
    }
}

// -------------------------------------------------- window + tray

/// First-run config backup seed. The window itself is a declared
/// `window()` in `App` (model v2): a plain root's host window never
/// shows again once hidden (`WindowRef::show` no-ops on the host), so
/// the tray's Open must target the declared window's ref instead.
fn prepare_window() {
    // Seed config.toml.bak so "Restore config backup" has something to
    // restore before the first edit of this run.
    if let Some(p) = config_path() {
        let bak = p.with_extension("toml.bak");
        if !bak.exists() {
            let _ = std::fs::copy(&p, &bak);
        }
    }
}

/// Starts the launcher (the full-screen cover shelf). Same resolution
/// order as the daemon: next to the exe, then the per-user install
/// dirs.
pub(crate) fn open_launcher() {
    log::warn!("gui: open launcher");
    let base = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from);
    let exe = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("mdrv-ds-launcher.exe")))
        .filter(|p| p.exists())
        .or_else(|| {
            base.as_ref()
                .map(|b| b.join("mdrv-ds").join("mdrv-ds-launcher.exe"))
                .filter(|p| p.exists())
        })
        .or_else(|| {
            base.map(|b| {
                b.join("Programs")
                    .join("mdrv-ds")
                    .join("mdrv-ds-launcher.exe")
            })
            .filter(|p| p.exists())
        });
    match exe {
        Some(exe) => {
            if let Err(e) = std::process::Command::new(&exe).spawn() {
                log::warn!("gui: launcher FAILED ({}): {e}", exe.display());
            }
        }
        None => log::warn!("gui: launcher exe not found"),
    }
}

/// Opens config.toml in the app that edits it.
pub(crate) fn open_config_file() {
    log::warn!("gui: open config");
    if let Some(p) = config_path() {
        let _ = nsh_core::element::open_path(p);
    }
}

/// Puts config.toml.bak back as config.toml and asks the daemon to read
/// it again. The line says how that went.
pub(crate) fn restore_config_backup(cmds: &CmdQ) -> String {
    let Some(p) = config_path() else {
        return "config: APPDATA unknown".to_owned();
    };
    let bak = p.with_extension("toml.bak");
    let msg = match std::fs::read_to_string(&bak) {
        Ok(prev) => match write_config_atomic(&p, &prev) {
            Ok(()) => {
                cmds.lock().unwrap().push_back(Cmd::Reload);
                "restored config.toml.bak".to_owned()
            }
            Err(e) => format!("restore failed: {e}"),
        },
        Err(_) => "no config backup yet".to_owned(),
    };
    msg
}

/// The DS artwork (gui/icon.svg): pink-to-purple gradient square with
/// a white "DS" rendered as paths (no font dependency). Tray state
/// lives in the tooltip, not the glyph.
pub(crate) fn icon_svg() -> String {
    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 180 180"><defs><linearGradient id="g" x1="0" y1="90" x2="180" y2="90" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#ff5d84"/><stop offset="1" stop-color="#aa46f0"/></linearGradient></defs><rect width="180" height="180" fill="url(#g)"/><path fill="#ffffff" d="m 41.536057,132.60791 q -1.536,0 -1.536,-1.536 v -80.768 q 0,-1.536 1.536,-1.536 h 18.304 q 14.464,0 21.76,8.832 7.296,8.704 7.296,26.624 v 10.752 q 0,18.944 -7.168,28.288 -7.168,9.344 -21.248,9.344 z m 14.336,-14.208 h 4.224 q 6.784,0 9.856,-5.632 3.072,-5.76 3.072,-17.664 v -10.88 q 0,-10.752 -3.2,-16 -3.072,-5.248 -10.24,-5.248 h -3.712 z m 60.308293,14.976 q -8.192,0 -13.184,-2.944 -4.863998,-3.072 -6.911998,-8.704 -1.92,-5.76 -1.28,-13.44 0.128,-1.664 1.28,-1.664 h 13.055998 q 1.152,0 1.024,1.536 -0.512,5.376 1.024,8.448 1.664,2.944 5.248,2.944 3.328,0 4.864,-1.92 1.536,-1.92 1.536,-6.272 0,-3.712 -1.28,-6.4 -1.152,-2.816 -3.968,-4.864 l -10.88,-8.448 q -6.016,-4.608 -8.959998,-9.856 -2.944,-5.248 -2.816,-13.056 0.128,-9.984 5.375998,-15.36 5.248,-5.376 15.616,-5.376 11.648,0 17.152,6.4 5.504,6.272 4.48,17.92 -0.128,1.792 -1.408,1.792 h -13.184 q -1.28,0 -1.152,-1.792 0.512,-4.48 -0.896,-7.424 -1.28,-3.072 -4.48,-3.072 -2.688,0 -4.224,1.792 -1.408,1.664 -1.536,5.376 0,3.712 1.536,6.272 1.536,2.432 4.096,4.48 l 10.752,8.192 q 4.352,3.2 6.912,6.528 2.56,3.2 3.584,7.296 1.152,3.968 1.152,9.6 -0.128,10.624 -5.504,16.384 -5.376,5.632 -17.024,5.632 z"/></svg>"##
        .to_owned()
}

pub(crate) fn svg_data_uri(svg: &str) -> String {
    let mut out = String::with_capacity(svg.len() + 24);
    out.push_str("data:image/svg+xml,");
    for byte in svg.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Battery line: always names the charge state, and says "unknown" rather
/// than inventing a level when the pad does not report one.
fn battery_label(s: &Status) -> String {
    let Some(pct) = s.battery else {
        return "unknown".into();
    };
    match s.charging.as_deref() {
        Some("full") => "full".into(),
        Some("charging") => format!("{pct}% (charging)"),
        Some("not-charging") => format!("{pct}% (not charging)"),
        Some("unknown") => format!("{pct}% (state unknown)"),
        _ => format!("{pct}%"),
    }
}

/// Battery line for one pad in the multi-pad list (same rules as
/// battery_label, off the snapshot fields).
fn pad_battery_label(p: &PadSnapshot) -> String {
    let Some(pct) = p.battery else {
        return "unknown".into();
    };
    match p.charging.as_deref() {
        Some("full") => "full".into(),
        Some("charging") => format!("{pct}% (charging)"),
        Some("not-charging") => format!("{pct}% (not charging)"),
        Some("unknown") => format!("{pct}% (state unknown)"),
        _ => format!("{pct}%"),
    }
}

fn tray_label(connected: bool, s: &Status) -> String {
    if !connected {
        "daemon off".into()
    } else if s.pads.len() > 1 {
        format!("{} pads", s.pads.len())
    } else if s.pad {
        format!("pad {}", s.transport)
    } else {
        "waiting".into()
    }
}

/// Tray tooltip: status line, plus battery when a pad is attached.
fn tray_tooltip(label: &str, s: &Status) -> String {
    if s.pad && s.battery.is_some() {
        format!("mdrv-ds \u{b7} {label} \u{b7} {}", battery_label(s))
    } else {
        format!("mdrv-ds \u{b7} {label}")
    }
}

/// A window ref filled in when the dashboard window's content first
/// builds; the tray's Open and click handlers show and focus it.
type WinSlot = Arc<OnceLock<WindowRef>>;

fn apply_tray(
    win: &WinSlot,
    status: &Signal<Status>,
    connected: &Signal<bool>,
    cmds: &CmdQ,
    cell: &CellRef,
    kb: &Rc<osk::Keyboard>,
) {
    log::warn!("tray: rebuilding the menu");
    let s = status.get();
    let conn = connected.get();
    let label = tray_label(conn, &s);
    let run = TrayTitleRun::new(label.clone());
    // Quick actions write the same config keys the window edits and queue
    // a reload; touch mode lands live (the daemon's pad loop re-reads it
    // every 500 ms), the haptics toggle when the sink respawns.
    let hapt_status = status.clone();
    let hapt_cmds = cmds.clone();
    let mode_status = status.clone();
    let mode_cmds = cmds.clone();
    let restore_cmds = cmds.clone();
    let restore_cell = cell.clone();
    // The keyboard is toggled here the way the chord and the pad's closers
    // do it (one path: the daemon hears `osk-on` / `osk-off` too); the
    // callbacks run on the engine's thread, like the signals they read.
    let kb = kb.clone();
    let menu: Vec<MenuItem> = vec![
        MenuItem::new("Show dashboard").on_select({
            let win = win.clone();
            move || {
                log::warn!("tray: action open");
                match win.get() {
                    Some(w) => {
                        w.show();
                        w.focus();
                    }
                    None => log::warn!("tray: open: the window has not built yet"),
                }
            }
        }),
        MenuItem::new("Open launcher").on_select(|| open_launcher()),
        MenuItem::new("Keyboard")
            .checked(kb.open.get())
            .on_select(move || {
                log::warn!("tray: action keyboard");
                osk::set_open(&kb, !kb.open.get());
            }),
        MenuItem::separator(),
        MenuItem::new("Haptics")
            .checked(s.haptics)
            .on_select(move || {
                log::warn!("tray: action haptics");
                let now = hapt_status.get().haptics;
                edit_and_reload(
                    "bt",
                    "haptics",
                    if now { "false" } else { "true" },
                    &hapt_cmds,
                );
            }),
        MenuItem::new("Absolute mouse")
            .checked(s.touch_mode == "absolute")
            .on_select(move || {
                log::warn!("tray: action mouse-mode");
                let next = if mode_status.get().touch_mode == "absolute" {
                    "'relative'"
                } else {
                    "'absolute'"
                };
                edit_and_reload("daemon", "touch_mode", next, &mode_cmds);
            }),
        MenuItem::new("Open config file").on_select(|| open_config_file()),
        MenuItem::new("Restore config backup").on_select(move || {
            log::warn!("tray: action restore");
            let msg = restore_config_backup(&restore_cmds);
            restore_cell.lock().unwrap().cfg_msg = msg;
        }),
        MenuItem::separator(),
        MenuItem::new("Quit").on_select(|| {
            log::warn!("tray: action quit");
            quit()
        }),
    ];
    set_tray(
        tray()
            .icon(ImageSrc::from(svg_data_uri(&icon_svg())))
            .tooltip(tray_tooltip(&label, &s))
            .title([run])
            .menu(menu)
            .on_click({
                let win = win.clone();
                move |_| {
                    if let Some(w) = win.get() {
                        w.show();
                        w.focus();
                    }
                }
            }),
    );
}

// ---------------------------------------------------------- app

use crate::ui::{Knobs, Ui};

/// The dashboard's size, and the least it takes: every screen fits the
/// small one (a screen that does not scrolls).
const WIN_W: f32 = 780.0;
const WIN_H: f32 = 520.0;
const WIN_MIN_W: f32 = 680.0;
const WIN_MIN_H: f32 = 460.0;

#[component]
pub fn App() -> impl IntoElement {
    // `--keyboard` shows only the keyboard: the dashboard starts
    // hidden (the `mdrv:dashboard` chord or the tray brings it back)
    // and the keyboard window starts open.
    let keyboard_start = std::env::args().any(|a| a == "--keyboard");
    // The shared pipe state, so the keyboard can reach the daemon from
    // its own keys (`osk::set_open`): both the `Ui`'s fields and the
    // keyboard's.
    let cell: CellRef = Arc::new(Mutex::new(Cell::default()));
    let cmds: CmdQ = Arc::new(Mutex::new(VecDeque::new()));
    let ui = Ui {
        nav: Arc::new(nav::Nav::new()),
        status: signal(Status::default()),
        logtail: signal(String::new()),
        connected: signal(false),
        reload_msg: signal(String::new()),
        notice: signal(String::new()),
        notice_at: std::cell::Cell::new(None),
        // Bumped once a second below: the footer's hints row is remade
        // through it, so a stale notice leaves without user input.
        note_beat: signal(0u64),
        chords: signal(Vec::<(String, String)>::new()),
        // theme mode: 0 = system, 1 = light, 2 = dark (u8 so it satisfies
        // signal's PartialEq bound without relying on foreign derives)
        theme_mode: signal(0u8),
        knobs: signal(Knobs::default()),
        pads_sig: signal(String::new()),
        pad_cmds: signal(false),
        disarm_pad: signal(String::new()),
        disarm_at: Arc::new(Mutex::new(None)),
        cmds: cmds.clone(),
        cell: cell.clone(),
        // The dashboard window's ref, filled when its content first
        // builds; the tray's Open and the show-or-hide chord use it.
        win: Arc::new(OnceLock::new()),
        // The chord legend's card (see `legend.rs`): what the
        // `mdrv:legend` chord shows, and when it was shown (the safety
        // timer's road: `seen` counts the shows, `at` stamps the one
        // the card carries).
        legend_rows: signal(Vec::<(SharedString, SharedString)>::new()),
        legend_hold_ms: signal(10_000u32),
        legend_open: signal(false),
        legend_seen: std::cell::Cell::new(0u64),
        legend_at: std::cell::Cell::new(None),
        // The on-screen keyboard (see `osk.rs`), starting open under
        // `--keyboard`; its `set_open` posts `osk-on` / `osk-off`
        // through the same queue and cell as the screens.
        kb: Rc::new(osk::Keyboard::new(keyboard_start, cell, cmds)),
        value_input: element_ref(),
        // The page's scroller and the app's copy of where it stands
        // (see `screens::scroll_page` and `Ui::key`): the wheel and
        // the right stick scroll the page, the ring's moves reveal
        // themselves in it.
        scroller: element_ref(),
        scroll_offset: std::cell::Cell::new(0.0),
        scroll_content: std::cell::Cell::new(0.0),
        scroll_viewport: std::cell::Cell::new(0.0),
        revealed: std::cell::Cell::new((usize::MAX, 0, 0)),
    };

    {
        let cell = ui.cell.clone();
        let cmds = ui.cmds.clone();
        std::thread::spawn(move || pipe_loop(cell, cmds));
    }

    // Window setup + first tray paint on the runtime thread.
    {
        let ui = ui.clone();
        spawn(async move {
            prepare_window();
            apply_tray(
                &ui.win,
                &ui.status,
                &ui.connected,
                &ui.cmds,
                &ui.cell,
                &ui.kb,
            );
        });
    }

    // 1 s sync: the config file (written by the screens and by hand), the
    // tray (imperative: it is rebuilt when what it shows changed) and the
    // footer's note beat (a stale notice leaves, the hints come back).
    {
        let ui = ui.clone();
        let tray_last = Arc::new(Mutex::new(String::new()));
        set_interval(Duration::from_secs(1), move || {
            ui.note_beat.set(ui.note_beat.get() + 1);
            ui.refresh_chords();
            ui.refresh_knobs();
            let s = ui.status.get();
            let conn = ui.connected.get();
            let want = tray_label(conn, &s);
            let sig = format!(
                "{want}|{:?}|{}|{}|{}",
                s.battery,
                s.haptics,
                s.touch_mode,
                ui.kb.open.get()
            );
            let mut last = tray_last.lock().unwrap();
            if *last != sig {
                *last = sig;
                drop(last);
                apply_tray(
                    &ui.win,
                    &ui.status,
                    &ui.connected,
                    &ui.cmds,
                    &ui.cell,
                    &ui.kb,
                );
            }
        });
    }

    // The tick (one frame): the pad's keys, the show-or-hide chord, where
    // the focus is (the daemon is told), a line from a thread, the
    // status. See `ui::tick`.
    {
        let ui = ui.clone();
        let seen = std::cell::Cell::new(0u64);
        let kb_seen = std::cell::Cell::new(0u64);
        let focus_for = std::cell::Cell::new(0u32);
        let nav_on = std::cell::Cell::new(false);
        set_interval(Duration::from_millis(16), move || {
            ui::tick(&ui, &seen, &kb_seen, &focus_for, &nav_on)
        });
    }

    // The legend's safety net: the daemon closes the card when a button
    // that was not held goes down, but if it dies mid-legend nothing
    // would — the GUI closes the card itself, a grace past the hold.
    {
        let ui = ui.clone();
        set_interval(Duration::from_millis(500), move || {
            if !ui.legend_open.get() {
                return;
            }
            let (generation, at) = (ui.legend_seen.get(), ui.legend_at.get());
            let grace = Duration::from_millis(ui.legend_hold_ms.get() as u64 + 1_500);
            let over = match at {
                Some(at) => at.elapsed() >= grace,
                // Open with nothing stamped: a show already ticked away.
                None => generation > 0,
            };
            if over {
                log::warn!("legend: safety timer closes the card (generation={generation})");
                ui.legend_open.set(false);
            }
        });
    }
    ui::bind_keys(&ui);

    // Model v2: the dashboard is a declared window, not the host - only a
    // real WindowRef's show/focus work from the tray (the host's are
    // no-ops). The slot fills on the content's first build, before any
    // tray click can land.
    let mut attrs = WindowAttributes::default();
    attrs.title = Some("mdrv-ds".into());
    attrs.close_on_press = Some(false);
    attrs.closable = Some(true);
    // Fully custom chrome: no system title bar or caption buttons (the
    // header is the bar: window_drag moves the window, its own buttons
    // minimize and hide). Resize borders keep working - the platform
    // answers edge hits inside the client area for frameless windows
    // that are resizable.
    attrs.frame = Some(WindowFrameStyle::None);
    attrs.min_size = Some(Some(Size {
        width: Points(WIN_MIN_W),
        height: Points(WIN_MIN_H),
    }));
    let dashboard = window()
        .id("dashboard")
        .kind(WindowKind::Normal)
        .default_size(Size {
            width: Points(WIN_W),
            height: Points(WIN_H),
        })
        // Hidden at the start under `--keyboard` (the keyboard shows
        // alone); the `mdrv:dashboard` chord or the tray brings it back.
        .open(!keyboard_start)
        .attributes(attrs)
        .content({
            let ui = ui.clone();
            move || {
                let win = current_window();
                if ui.win.set(win.clone()).is_ok() {
                    // First build only (Fn closure rebuilds would stack
                    // handlers): the X - close_on_press is off, so it
                    // never actually closes - hides the dashboard and
                    // the tray keeps the app alive.
                    let w = win.clone();
                    win.on_close_press(move |_| w.hide());
                }
                screens::dashboard(ui.clone())
            }
        });

    // The app's windows: the dashboard, the chord legend's beside it,
    // and the on-screen keyboard's (`osk.rs`), which opens while
    // `kb.open` holds. Each window's content works on its own window
    // (`current_window` inside a window's content is that window); the
    // dashboard's slot above is the dashboard only, so the tray and
    // the chords keep driving it.
    view()
        .child(dashboard)
        .child(legend::legend_window(&ui))
        .child(osk::window(&ui))
}

// ------------------------------------------------------------- tests

#[cfg(test)]
const CFG: &str = "# top comment\n\
[bt]\n\
audio = true\n\
route = 'auto'\n\
volume = 30\n\
haptic_gain = 1.0\n\
\n\
[usb]\n\
volume = 60\n";

#[test]
fn set_toml_int_replaces_only_target_section() {
    let out = set_toml_key(CFG, "bt", "volume", "35").unwrap();
    assert!(out.contains("volume = 35"));
    assert!(out.contains("volume = 60")); // [usb] untouched
    assert!(out.contains("# top comment"));
}

#[test]
fn set_toml_quoted_string_replaces_value() {
    let out = set_toml_key(CFG, "bt", "route", "'jack'").unwrap();
    assert!(out.contains("route = 'jack'"));
    assert!(!out.contains("route = 'auto'"));
}

#[test]
fn set_toml_missing_key_or_section_is_none() {
    assert!(set_toml_key(CFG, "bt", "nope", "1").is_none());
    assert!(set_toml_key(CFG, "audio", "volume", "1").is_none());
}

#[test]
fn toml_value_needs_well_formed_literals() {
    // Strings must arrive quoted (bare words are not TOML values).
    assert!(toml_value("'absolute'").is_some());
    assert!(toml_value("absolute").is_none());
}

#[test]
fn set_toml_keeps_comments_and_trailing_newline() {
    let out = set_toml_key(CFG, "usb", "volume", "55").unwrap();
    assert!(out.ends_with('\n'));
    assert!(out.lines().filter(|l| l.trim().starts_with('#')).count() == 1);
}

#[test]
fn upsert_inserts_after_section_header() {
    let src = "[bt]\nvolume = 30\n\n[chords]\n";
    let out = upsert_toml_key(src, "chords", "south", "'shell:hi'").unwrap();
    assert!(out.contains("[chords]\nsouth = 'shell:hi'"));
    assert!(out.ends_with('\n'));
}

#[test]
fn upsert_adds_absent_knob_to_existing_section() {
    // Regression: the tray's mouse-mode flip wrote nothing when [daemon]
    // had no touch_mode key yet (the strict set returned None and the
    // edit was skipped silently).
    let src = "[daemon]\nmargin = 8\n";
    let out = upsert_toml_key(src, "daemon", "touch_mode", "'absolute'").unwrap();
    assert!(out.contains("touch_mode = 'absolute'"));
    assert!(out.contains("margin = 8"));
}

#[test]
fn upsert_replaces_when_present() {
    let src = "[chords]\nsouth = 'old'\n";
    let out = upsert_toml_key(src, "chords", "south", "'new'").unwrap();
    assert!(out.contains("south = 'new'"));
    assert!(!out.contains("old"));
}

#[test]
fn upsert_creates_a_missing_section_at_the_end() {
    // [pads] first appears on the first Make-P1 click; the write must
    // not be refused just because the section was never in the file.
    let out = upsert_toml_key(CFG, "pads", "p1", "'a453854cdafd'").unwrap();
    assert!(out.contains("[pads]"));
    assert!(out.contains("p1 = 'a453854cdafd'"));
    // The existing sections survive untouched.
    assert!(out.contains("audio = true"));
    // And the created section round-trips through the parser.
    assert!(
        upsert_toml_key(&out, "pads", "p1", "'other'")
            .unwrap()
            .contains("p1 = 'other'")
    );
}

#[test]
fn delete_removes_line_and_reports_missing() {
    let out = delete_toml_key(CFG, "bt", "haptic_gain").unwrap();
    assert!(!out.contains("haptic_gain"));
    assert!(delete_toml_key(CFG, "bt", "nope").is_none());
}

#[test]
fn set_toml_preserves_trailing_comment_on_line() {
    let src = "[bt]\nvolume = 30 # mixer note\n";
    let out = set_toml_key(src, "bt", "volume", "45").unwrap();
    assert!(out.contains("volume = 45 # mixer note"));
}

#[test]
fn set_toml_handles_multiline_array_value() {
    let src = "[calibration]\nblock = [1, 2]\n";
    let out = set_toml_key(src, "calibration", "block", "[3, 4]").unwrap();
    assert!(out.contains("block = [3, 4]"));
}

#[test]
fn set_toml_rejects_junk_value() {
    assert!(set_toml_key(CFG, "bt", "volume", "bogus!!").is_none());
    assert!(set_toml_key(CFG, "bt", "volume", "1\n2").is_none());
}

#[test]
fn upsert_appends_at_section_end_when_other_keys_exist() {
    let src = "[chords]\nr3 = 'x'\n";
    let out = upsert_toml_key(src, "chords", "south", "'y'").unwrap();
    let r3 = out.find("r3").unwrap();
    let south = out.find("south").unwrap();
    assert!(r3 < south); // appended after the existing binding
}

#[test]
fn read_chords_parses_bindings_and_skips_comments() {
    let src = "# c\n[chords]\nsouth = 'shell:hi'   # a comment\nl1 = 'mdrv:dashboard' # another\n# east = 'no'\n\n[usb]\nvolume = 60\n";
    let chords = read_chords(src);
    assert_eq!(
        chords,
        vec![
            ("south".to_owned(), "shell:hi".to_owned()),
            ("l1".to_owned(), "mdrv:dashboard".to_owned()),
        ]
    );
    assert!(read_chords("[bt]\nvolume = 30\n").is_empty());
}

#[test]
fn log_dump_path_is_named_gui_log() {
    if std::env::var("LOCALAPPDATA").is_ok() {
        let p = crate::screens::log_dump_path().expect("path");
        assert!(p.ends_with("gui-log.txt"));
    }
}

#[test]
fn pads_survive_the_wire() {
    let js = r#"{"pad":true,"jack":false,"bt_volume":0,"usb_volume":0,"forward":false,"haptics":false,"haptic_gain":1.0,"config_valid":true,"pads":[{"identity":"a","model":"dualsense","transport":"usb","battery":80,"charging":"charging","p1":true,"brightness":1,"pattern":-1},{"identity":"b","model":"dualshock4","transport":"usb","battery":null,"charging":null,"p1":false}]}"#;
    let s: Status = serde_json::from_str(js).unwrap();
    assert_eq!(s.pads.len(), 2);
    assert!(s.pads[0].p1);
    assert_eq!(s.pads[0].model, "dualsense");
    assert_eq!(s.pads[0].battery, Some(80));
    assert_eq!(s.pads[0].brightness, Some(1));
    assert_eq!(s.pads[0].pattern, Some(-1));
    assert_eq!(s.pads[1].model, "dualshock4");
    assert_eq!(s.pads[1].battery, None);
    assert_eq!(s.pads[1].brightness, None);
    assert!(!s.pads[1].p1);
    // Older daemons (protocol v1) send no pads at all.
    let old: Status = serde_json::from_str(
        r#"{"pad":true,"jack":false,"bt_volume":0,"usb_volume":0,"forward":false,"haptics":false,"haptic_gain":1.0,"config_valid":true}"#,
    )
    .unwrap();
    assert!(old.pads.is_empty());
}

#[test]
fn autostart_defaults_false_and_round_trips() {
    // A daemon that does not know the knob yet (older build): the keys
    // are absent, so the row stays off.
    let old: Status = serde_json::from_str(
        r#"{"pad":true,"jack":false,"bt_volume":0,"usb_volume":0,"forward":false,"haptics":false,"haptic_gain":1.0,"config_valid":true}"#,
    )
    .unwrap();
    assert!(!old.autostart);
    assert!(!old.autostart_gui);
    let s: Status = serde_json::from_str(
        r#"{"pad":false,"jack":false,"bt_volume":0,"usb_volume":0,"forward":false,"haptics":false,"haptic_gain":1.0,"config_valid":true,"autostart":true,"autostart_gui":false}"#,
    )
    .unwrap();
    assert!(s.autostart);
    assert!(!s.autostart_gui);
}

#[test]
fn cmd_line_serializes_the_autostart_verb() {
    assert_eq!(
        cmd_line(&Cmd::Autostart(true)),
        "{\"v\":2,\"cmd\":\"autostart\",\"value\":\"on\"}"
    );
    assert_eq!(
        cmd_line(&Cmd::Autostart(false)),
        "{\"v\":2,\"cmd\":\"autostart\",\"value\":\"off\"}"
    );
}

#[test]
fn cmd_line_serializes_the_keyboard_flag() {
    assert_eq!(cmd_line(&Cmd::Osk(true)), "{\"v\":2,\"cmd\":\"osk-on\"}");
    assert_eq!(cmd_line(&Cmd::Osk(false)), "{\"v\":2,\"cmd\":\"osk-off\"}");
}

#[test]
fn battery_label_names_the_charge_state() {
    let mut s = Status {
        pad: true,
        battery: Some(75),
        charging: Some("charging".into()),
        ..Default::default()
    };
    assert_eq!(battery_label(&s), "75% (charging)");
    s.charging = Some("full".into());
    assert_eq!(battery_label(&s), "full");
    s.charging = Some("not-charging".into());
    assert_eq!(battery_label(&s), "75% (not charging)");
    s.charging = None;
    assert_eq!(battery_label(&s), "75%");
    // No reading at all must not look like 0 %.
    assert_eq!(battery_label(&Status::default()), "unknown");
}

#[test]
fn tray_tooltip_only_shows_battery_with_a_pad() {
    let s = Status {
        pad: true,
        battery: Some(40),
        charging: Some("discharging".into()),
        ..Default::default()
    };
    assert_eq!(
        tray_tooltip("pad bt", &s),
        "mdrv-ds \u{b7} pad bt \u{b7} 40%"
    );
    assert_eq!(
        tray_tooltip("waiting", &Status::default()),
        "mdrv-ds \u{b7} waiting"
    );
}
