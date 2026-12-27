//! mdrv-ds GUI: tray-resident dashboard for the mdrv-ds daemon.
//!
//! The window is the dashboard (hidden at start; opened from the tray),
//! organized into four tabs: Status, Knobs, Chords, Log. A std::thread
//! owns the blocking pipe I/O (`\\.\pipe\mdrv-ds`, JSON lines v1) and
//! writes into a `Cell`; the nsh runtime syncs signals from that cell
//! once a second (mdrv-oq's tick pattern), so no signal is ever touched
//! off the runtime thread. Tab switching rides on `each()` over a
//! one-item signal (the nsh structural-reactivity primitive).
//!
//! Knobs marked LIVE are applied by the daemon within ~2 s of the
//! reload command (the routing loop / BT sink re-read config.toml per
//! cycle, and a chord edit rebuilds the chord engine in place).
//! Structural knobs (forward_device, buffer_ms, bitrate) need a
//! daemon restart - this UI never pretends otherwise: the daemon's
//! reload reply lists them under `pending`, and the feedback line says
//! "restart the daemon for: ...".

use nsh_base::theme;
use nsh_base::{ScrollbarLook, ScrollbarMode, ScrollbarMotion, ScrollbarTheme};
use nsh_core::desktop::{TrayTitleRun, WindowAttributes, WindowKind};
use nsh_core::element::desktop::{
    MenuItem, WindowRef, current_window, quit, set_tray, tray, window,
};
use nsh_core::element::{ImageSrc, input};
use nsh_core::geometry::{Points, Size};
use nsh_core::prelude::*;
use serde::Deserialize;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use toml_edit::DocumentMut;

pub mod background;
pub mod launcher;
pub mod toast;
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
}

/// Everything the UI syncs once a second. The pipe thread produces,
/// the interval tick consumes; short locks only. `chords` and `cfg_msg`
/// are written by UI closures themselves (config file I/O), so they
/// live in the cell instead of coming from the pipe thread.
#[derive(Default)]
struct Cell {
    status: Status,
    log: String,
    connected: bool,
    reload_msg: String,
    cfg_msg: String,
    chords: Vec<(String, String)>,
}

/// UI -> pipe-thread command queue. Never fails and survives
/// reconnects (unlike an mpsc whose Receiver dies with a session).
type CmdQ = Arc<Mutex<VecDeque<Cmd>>>;
type CellRef = Arc<Mutex<Cell>>;

enum Cmd {
    Reload,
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
                let mut val = t[eq + 1..].trim().to_owned();
                if val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2 {
                    val = val[1..val.len() - 1].to_owned();
                }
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

/// L2/R2 trigger threshold from [chords] (percent of full pull).
fn read_chords_threshold(src: &str) -> String {
    src.parse::<DocumentMut>()
        .ok()
        .and_then(|d| {
            d.get("chords")?
                .get("trigger_threshold")?
                .as_str()
                .map(String::from)
        })
        .unwrap_or_else(|| "25".into())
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

/// "100" -> Some(100); "130" -> Some(100) (clamped); "abc" -> None.
fn parse_volume(s: &str) -> Option<u8> {
    s.trim().parse::<u8>().ok().map(|v| v.min(100))
}

/// "1" -> "1.00"; "1.05" -> "1.05"; "3.5" -> "3.00" (clamped 0..3);
/// junk -> None. Always keeps a decimal point (TOML float).
fn parse_gain(s: &str) -> Option<String> {
    let v: f32 = s.trim().parse().ok()?;
    if !v.is_finite() {
        return None;
    }
    Some(format!("{:.2}", v.clamp(0.0, 3.0)))
}

// --------------------------------------------------- pipe client

fn pipe_loop(cell: CellRef, cmds: CmdQ) {
    loop {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(PIPE_NAME);
        let Ok(file) = file else {
            let mut c = cell.lock().unwrap();
            c.connected = false;
            drop(c);
            std::thread::sleep(Duration::from_secs(2));
            continue;
        };
        cell.lock().unwrap().connected = true;
        // Ask for the current status right away: the daemon pushes only
        // on change, so without this a late joiner shows defaults
        // ("Config invalid", 0% volumes) until something changes.
        if let Ok(mut w0) = file.try_clone() {
            let line = format!("{{\"v\":{PROTO},\"cmd\":\"get-status\"}}");
            let _ = writeln!(w0, "{line}").and_then(|_| w0.flush());
        }
        // Command pump: dies silently when the pipe breaks; a fresh one
        // is spawned on the next connect. 200 ms drain cadence is fine
        // for human-triggered reloads.
        if let Ok(mut writer) = file.try_clone() {
            let cmds = cmds.clone();
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_millis(200));
                    let Some(cmd) = cmds.lock().unwrap().pop_front() else {
                        continue;
                    };
                    let line = match cmd {
                        Cmd::Reload => format!("{{\"v\":{PROTO},\"cmd\":\"reload\"}}"),
                    };
                    if writeln!(writer, "{line}")
                        .and_then(|_| writer.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
        let reader = BufReader::new(file);
        // The daemon bumps shot_seq on every Share-button shot; 0 is
        // "no shot yet", so a fresh daemon's first shot (seq 1) always
        // differs from the tracker no matter where it restarts from.
        let mut last_shot = 0u64;
        let mut last_vol_seq = 0u64;
        for line in reader.lines() {
            let Ok(line) = line else { break };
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
                    c.reload_msg = format!("error: {}", p.msg.unwrap_or_default());
                }
                _ => {}
            }
        }
        cell.lock().unwrap().connected = false;
        std::thread::sleep(Duration::from_secs(1));
    }
}

// -------------------------------------------------- window + tray

/// Scrollbar theme + first-run config backup seed. The window itself is
/// a declared `window()` in `App` (model v2): a plain root's host window
/// never shows again once hidden (`WindowRef::show` no-ops on the host),
/// so the tray's Open must target the declared window's ref instead.
fn prepare_window() {
    // Draw every scroll view's bar with our own minimal one in place of the
    // platform's: the platform indicator is invisible until scrolled and
    // cannot be grabbed. Hover mode keeps ours out of the way until the
    // pointer reaches the edge.
    nsh_base::set_scrollbar_theme(Some(scroll_theme()));
    // Seed config.toml.bak so "Restore config backup" has something to
    // restore before the first edit of this run.
    if let Some(p) = config_path() {
        let bak = p.with_extension("toml.bak");
        if !bak.exists() {
            let _ = std::fs::copy(&p, &bak);
        }
    }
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

fn pad_label(s: &Status) -> String {
    if !s.pad {
        return "no pad".into();
    }
    let transport = match s.transport.as_str() {
        "bt" => "BT",
        "usb" => "USB",
        other => other,
    };
    if s.model.is_empty() {
        format!("connected ({transport})")
    } else {
        format!("{} ({transport})", s.model)
    }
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
        MenuItem::new("Open launcher").on_select(|| {
            log::warn!("tray: action open-launcher");
            // Same resolution order as the daemon: next to the exe, then
            // the per-user install dirs.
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
                        log::warn!("tray: launcher FAILED ({}): {e}", exe.display());
                    }
                }
                None => log::warn!("tray: launcher exe not found"),
            }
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
        MenuItem::new("Open config file").on_select(|| {
            log::warn!("tray: action open-config");
            if let Some(p) = config_path() {
                let _ = nsh_core::element::open_path(p);
            }
        }),
        MenuItem::new("Restore config backup").on_select(move || {
            log::warn!("tray: action restore");
            let Some(p) = config_path() else { return };
            let bak = p.with_extension("toml.bak");
            let msg = match std::fs::read_to_string(&bak) {
                Ok(prev) => match write_config_atomic(&p, &prev) {
                    Ok(()) => {
                        restore_cmds.lock().unwrap().push_back(Cmd::Reload);
                        "restored config.toml.bak".to_owned()
                    }
                    Err(e) => format!("restore failed: {e}"),
                },
                Err(_) => "no config backup yet".to_owned(),
            };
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

// ----------------------------------------------------- ui helpers

fn row(
    label: &'static str,
    value: impl IntoReactive<nsh_core::element::SharedString>,
) -> impl IntoElement {
    view()
        .flex_row()
        .w_full()
        .justify_between()
        .child(
            text(label)
                .text_size(px(13.0))
                .text_color(move || theme().muted_foreground),
        )
        .child(text(value).text_size(px(13.0)))
}

/// Hover surface for a `secondary` chip: one subtle step (~8% of the
/// lightness axis), derived from the theme's own `secondary` token so
/// it follows any theme. The default theme's `accent` equals
/// `secondary` exactly (shadcn neutral), so it is useless as a hover.
fn hover_bg() -> AdaptiveColor {
    let s = theme().secondary;
    AdaptiveColor::new(s.light.darken(0.08), s.dark.lighten(0.08))
}

/// Pressed wash: the hover step pushed further, so a held control reads as
/// held. Same token, so the two states never drift apart. Calibrated in the
/// running app: light `#F5F5F5` â†’ `#A1A1A1`, dark `#262626` â†’ `#313131`
/// against a `#E1E1E1` / `#292929` hover.
fn press_bg() -> AdaptiveColor {
    let s = theme().secondary;
    AdaptiveColor::new(s.light.darken(0.20), s.dark.lighten(0.30))
}

/// Placeholder text: a step more contrast than `muted_foreground` so it
/// clears 4.5:1 on the `secondary` field background in both themes.
/// Resolved through `element::color` (one appearance), so it must be passed
/// as a closure â€” a resolved value would freeze at the build appearance.
fn placeholder_color() -> Hsla {
    let m = theme().muted_foreground;
    nsh_core::element::color(AdaptiveColor::new(
        m.light.darken(0.05),
        m.dark.lighten(0.04),
    ))
}

/// Card fill: a clear step off the page in light (white-on-white cards have
/// no edge), exactly `card` in dark where the page is already dark.
fn card_bg() -> AdaptiveColor {
    let c = theme().card;
    AdaptiveColor::new(c.light.darken(0.055), c.dark)
}

/// Card hairline: one step darker than the page border in light so the
/// card reads as a surface even before its fill is noticed.
fn card_border() -> AdaptiveColor {
    let b = theme().border;
    AdaptiveColor::new(b.light.darken(0.05), b.dark)
}

/// The thumb of the content scroll bar: a thin `foreground` pill that takes
/// one step more opacity under the pointer and another while dragged. Its
/// states are Tailwind classes (the component's own `hover:` / `active:`
/// hooks); the colours come from the theme token, so one string serves both
/// appearances.
const SCROLL_THUMB: &str =
    "rounded-full bg-foreground/20 hover:bg-foreground/35 active:bg-foreground/50";

/// The bar's timing: a short fade in, a longer fade out, and a short idle
/// before it leaves, so it never blinks while the pointer passes.
/// `ScrollbarMotion` is `non_exhaustive`, hence the field writes.
fn scroll_motion() -> ScrollbarMotion {
    let mut m = ScrollbarMotion::default();
    m.idle = 1200.0;
    m.enter = 120.0;
    m.exit = 200.0;
    m
}

/// The bar a scroll view draws instead of the platform's indicator: a
/// 12 px overlay strip at the right edge, unseen until the pointer is on
/// it, with a 4 px draggable thumb and no rail.
///
/// It is the core's built-in bar (`set_scrollbar_theme`), which the core
/// lays over the view's viewport and pins there while the content scrolls.
/// Mounting a `Scrollbar` by hand instead put it in the content's
/// coordinates: it slid away while dragging and its strip swallowed the
/// wheel.
fn scroll_theme() -> ScrollbarTheme {
    let mut look = ScrollbarLook::default();
    look.class = Some(SharedString::from("absolute inset-y-0 right-0 w-3 p-1"));
    look.thumb_class = Some(SharedString::from(SCROLL_THUMB));
    look.accessibility_label = Some(SharedString::from("Content scroll bar"));
    let mut theme = ScrollbarTheme::default();
    theme.mode = ScrollbarMode::Hover;
    theme.motion = scroll_motion();
    theme.min_thumb_length = px(40.0);
    theme.vertical = Some(look);
    theme
}

fn chip(
    label: impl IntoReactive<nsh_core::element::SharedString>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    view()
        .flex_shrink(0.0)
        .min_w(px(40.0))
        .px(px(10.0))
        .py(px(4.0))
        .rounded(move || theme().radius)
        // Always-on 1px border so the focus ring from keyboard Tab
        // cycling has width to color; invisible until focused.
        .border_1()
        .border_color(AdaptiveColor::TRANSPARENT)
        .bg(move || theme().secondary)
        .text_color(move || theme().secondary_foreground)
        .hover(|s| s.bg(hover_bg()))
        .active(|s| s.bg(press_bg()))
        .focus(|s| s.border_color(move || theme().ring))
        .cursor_pointer()
        .on_press(on_press)
        .child(text(label).text_size(px(13.0)))
}

/// A tab: quiet text when inactive, pops on `secondary` when active.
fn tab_chip(
    label: &'static str,
    active: impl Fn() -> bool + Clone + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    let active_fg = active.clone();
    let active_hover = active.clone();
    let active_press = active.clone();
    view()
        .flex_shrink(0.0)
        .px(px(10.0))
        .py(px(4.0))
        .rounded(move || theme().radius)
        .border_1()
        .border_color(AdaptiveColor::TRANSPARENT)
        .bg(move || {
            if active() {
                theme().secondary
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .hover(move |s| if active_hover() { s } else { s.bg(hover_bg()) })
        .active(move |s| if active_press() { s } else { s.bg(press_bg()) })
        .text_color(move || {
            if active_fg() {
                theme().foreground
            } else {
                theme().muted_foreground
            }
        })
        .focus(|s| s.border_color(move || theme().ring))
        .cursor_pointer()
        .on_press(on_press)
        .child(text(label).text_size(px(13.0)))
}

/// A settings line (mdrv-oq's `setting_row`): name + live value
/// stacked on the left, the controls on the right.
fn knob_row(
    name: &'static str,
    value: impl Fn() -> String + 'static,
    controls: impl IntoElement,
) -> impl IntoElement {
    view()
        .flex_row()
        .flex_wrap()
        .w_full()
        .gap(px(8.0))
        .items_center()
        .justify_between()
        .child(
            view()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .flex_col()
                .gap(px(2.0))
                .child(
                    text(name)
                        .text_size(px(13.0))
                        .text_color(move || theme().muted_foreground),
                )
                .child(text(value).text_size(px(13.0))),
        )
        .child(controls)
}

fn chips(only: impl IntoIterator<Item = impl IntoElement>) -> impl IntoElement {
    let mut v = view()
        .flex_row()
        .flex_wrap()
        .flex_1()
        .min_w(px(0.0))
        .justify_end()
        .gap(px(6.0));
    for c in only {
        v = v.child(c);
    }
    v
}

/// A titled, elevated section (mdrv-oq's Settings card).
fn card(title: &'static str, rows: impl IntoIterator<Item = impl IntoElement>) -> impl IntoElement {
    let mut v = view()
        .flex_col()
        .w_full()
        .gap(px(10.0))
        .p(px(12.0))
        .rounded(move || theme().radius)
        .border_1()
        .border_color(move || card_border())
        .bg(move || card_bg())
        .child(
            text(title)
                .text_size(px(13.0))
                .text_color(move || theme().muted_foreground),
        );
    for r in rows {
        v = v.child(r.into_element());
    }
    v
}

/// A single-line input. `value` follows the bound reactive string both
/// ways (mdrv-oq's masked-key pattern); the placeholder shows the
/// current effective value.
fn num_input(
    value: impl IntoReactive<String> + 'static,
    on_change: impl Fn(&str) + 'static,
    placeholder: impl IntoReactive<String> + 'static,
) -> impl IntoElement {
    view()
        .flex_shrink(0.0)
        .w(px(96.0))
        .min_w(px(52.0))
        .px(px(8.0))
        .py(px(3.0))
        .rounded(move || theme().radius)
        .border_1()
        .border_color(AdaptiveColor::TRANSPARENT)
        .bg(move || theme().secondary)
        .hover(|s| s.bg(hover_bg()))
        .active(|s| s.bg(press_bg()))
        .focus(|s| s.border_color(move || theme().ring))
        .cursor(nsh_core::element::Cursor::Text)
        .child(
            input()
                .flex_1()
                .value(value)
                .placeholder(placeholder)
                // Placeholder is the only reading of an empty field, so it
                // gets a step more contrast than `muted_foreground` (which
                // sits at 3.7:1 on `secondary` in light).
                .placeholder_color(move || placeholder_color())
                .on_change(on_change),
        )
}

/// -5 / +5 volume chip; clamps 0-100 and reads the current value from
/// the status signal at press time.
fn vol_chip(
    label: &'static str,
    delta: i16,
    bt_side: bool,
    status: Signal<Status>,
    cmds: CmdQ,
    cell: CellRef,
) -> impl IntoElement {
    chip(label, move || {
        let cur = if bt_side {
            status.get().bt_volume
        } else {
            status.get().usb_volume
        };
        let next = (cur as i16 + delta).clamp(0, 100);
        let msg = edit_and_reload(
            if bt_side { "bt" } else { "usb" },
            "volume",
            &next.to_string(),
            &cmds,
        );
        cell.lock().unwrap().cfg_msg = msg;
    })
}

/// A chip that writes a fixed TOML literal and reloads.
fn fix_chip(
    label: &'static str,
    section: &'static str,
    key: &'static str,
    value: &'static str,
    cmds: CmdQ,
    cell: CellRef,
) -> impl IntoElement {
    chip(label, move || {
        let msg = edit_and_reload(section, key, value, &cmds);
        cell.lock().unwrap().cfg_msg = msg;
    })
}

/// The BT route knob as a single cycling chip: auto -> jack -> speaker.
fn route_chip(status: Signal<Status>, cmds: CmdQ, cell: CellRef) -> impl IntoElement {
    chip(
        move || format!("route: {}", status.get().route),
        move || {
            let next = match status.get().route.as_str() {
                "auto" => "'jack'",
                "jack" => "'speaker'",
                _ => "'auto'",
            };
            let msg = edit_and_reload("bt", "route", next, &cmds);
            cell.lock().unwrap().cfg_msg = msg;
        },
    )
}

// ----------------------------------------------------------- tabs

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Tab {
    Status,
    Chords,
    Appearance,
    Log,
}

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Tab::Status => "Status",
            Tab::Chords => "Chords",
            Tab::Appearance => "Appearance",
            Tab::Log => "Log",
        }
    }
    const ALL: [Tab; 4] = [Tab::Status, Tab::Chords, Tab::Appearance, Tab::Log];
}

fn tab_bar(tab: Signal<Tab>) -> impl IntoElement {
    let mut v = view()
        .flex_row()
        .flex_wrap()
        .gap(px(4.0))
        .w_full()
        .px(px(20.0));
    for t in Tab::ALL {
        let tab2 = tab.clone();
        let tab3 = tab.clone();
        v = v.child(tab_chip(
            t.label(),
            move || tab2.get() == t,
            move || tab3.set(t),
        ));
    }
    v
}

/// Pads card: one row per connected pad, in player order (P1 first),
/// each non-P1 pad with a Make-P1 chip. The chip writes [pads].p1 -
/// a hot knob the daemon's pad readers re-evaluate every tick - so a
/// swap lands without a reconnect.
fn pads_card(status: Signal<Status>, cmds: CmdQ) -> impl IntoElement {
    card(
        "Pads",
        [each(
            {
                let s = status.clone();
                move || s.get().pads
            },
            // Key carries the p1 flag: a Make-P1 flip changes the key,
            // so the row rebuilds and the chip shows on the right pad.
            |p: &PadSnapshot| format!("{}|{}", p.identity, p.p1),
            move |p: ReadSignal<PadSnapshot>, _| -> AnyElement {
                // render_fn is Fn: re-clone the Arc for each invocation
                // so the press closure can own it.
                let cmds = cmds.clone();
                let mut v = view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(text(move || {
                        let p = p.get();
                        if p.p1 {
                            format!("P1 \u{b7} {} ({})", p.model, p.transport)
                        } else {
                            format!("{} ({})", p.model, p.transport)
                        }
                    }))
                    .child(text(move || {
                        let p = p.get();
                        if p.identity.is_empty() {
                            pad_battery_label(&p)
                        } else {
                            format!("{} \u{b7} {}", pad_battery_label(&p), p.identity)
                        }
                    }));
                let me = p.get();
                if !me.p1 && !me.identity.is_empty() {
                    let id = me.identity.clone();
                    v = v.child(chip("Make P1", move || {
                        let msg = edit_and_reload("pads", "p1", &format!("'{id}'"), &cmds);
                        log::warn!("pads: make-p1: {msg}");
                    }));
                }
                v.into_element()
            },
        )
        .into_element()],
    )
}

/// Status + knobs in one place (they cover the same config): read-only
/// live state in one card, the hot knobs with their live values in
/// another, mdrv-oq style.
fn status_tab(
    status: Signal<Status>,
    reload_msg: Signal<String>,
    cmds: CmdQ,
    cell: CellRef,
) -> impl IntoElement {
    let bt_draft = signal(String::new());
    let usb_draft = signal(String::new());
    let gain_draft = signal(String::new());
    let bt_set = bt_draft.clone();
    let usb_set = usb_draft.clone();
    let gain_set = gain_draft.clone();
    // Per-row clones: each `move` closure consumes its own Arc.
    let cmds_route = cmds.clone();
    let cmds_bt = cmds.clone();
    let cmds_usb = cmds.clone();
    let cmds_gain = cmds.clone();
    let cmds_reload = cmds.clone();
    let cmds_pads = cmds.clone();
    let cell_route = cell.clone();
    let cell_bt = cell.clone();
    let cell_usb = cell.clone();
    let cell_gain = cell.clone();
    view()
        .flex_col()
        .w_full()
        .gap(px(12.0))
        .child(card(
            "Live",
            [
                row("Pad", move || pad_label(&status.get())).into_element(),
                row("Battery", move || battery_label(&status.get())).into_element(),
                row("Touch mode", move || status.get().touch_mode).into_element(),
                row("Jack", move || {
                    if status.get().jack {
                        "plugged".to_owned()
                    } else {
                        "unplugged".to_owned()
                    }
                })
                .into_element(),
                row("Route", move || status.get().route.clone()).into_element(),
                row("Forward", move || {
                    let s = status.get();
                    if s.forward {
                        format!("on \u{2192} {} (device change = restart)", s.forward_device)
                    } else {
                        "off".to_owned()
                    }
                })
                .into_element(),
                row("Config", move || {
                    let s = status.get();
                    if s.config_valid {
                        "valid".to_owned()
                    } else if s.config_error.is_empty() {
                        "invalid".to_owned()
                    } else {
                        s.config_error.clone()
                    }
                })
                .into_element(),
            ],
        ))
        .child(pads_card(status.clone(), cmds_pads))
        .child(card(
            "Knobs",
            [
                knob_row(
                    "Route",
                    move || status.get().route.clone(),
                    route_chip(status.clone(), cmds_route, cell_route),
                )
                .into_element(),
                knob_row(
                    "BT volume",
                    move || format!("{}%", status.get().bt_volume),
                    chips([
                        num_input(
                            bt_draft,
                            move |v: &str| bt_set.set(v.to_owned()),
                            move || format!("{}%", status.get().bt_volume),
                        )
                        .into_element(),
                        chip("Set", move || {
                            let msg = match parse_volume(&bt_draft.get()) {
                                Some(v) => {
                                    edit_and_reload("bt", "volume", &v.to_string(), &cmds_bt)
                                }
                                None => "volume: 0-100 number".into(),
                            };
                            cell_bt.lock().unwrap().cfg_msg = msg;
                        })
                        .into_element(),
                        vol_chip("-5", -5, true, status.clone(), cmds.clone(), cell.clone())
                            .into_element(),
                        vol_chip("+5", 5, true, status.clone(), cmds.clone(), cell.clone())
                            .into_element(),
                    ]),
                )
                .into_element(),
                knob_row(
                    "USB volume",
                    move || format!("{}%", status.get().usb_volume),
                    chips([
                        num_input(
                            usb_draft,
                            move |v: &str| usb_set.set(v.to_owned()),
                            move || format!("{}%", status.get().usb_volume),
                        )
                        .into_element(),
                        chip("Set", move || {
                            let msg = match parse_volume(&usb_draft.get()) {
                                Some(v) => {
                                    edit_and_reload("usb", "volume", &v.to_string(), &cmds_usb)
                                }
                                None => "volume: 0-100 number".into(),
                            };
                            cell_usb.lock().unwrap().cfg_msg = msg;
                        })
                        .into_element(),
                        vol_chip("-5", -5, false, status.clone(), cmds.clone(), cell.clone())
                            .into_element(),
                        vol_chip("+5", 5, false, status.clone(), cmds.clone(), cell.clone())
                            .into_element(),
                    ]),
                )
                .into_element(),
                knob_row(
                    "Haptic gain",
                    move || format!("{:.2}", status.get().haptic_gain),
                    chips([
                        num_input(
                            gain_draft,
                            move |v: &str| gain_set.set(v.to_owned()),
                            move || format!("{:.2}", status.get().haptic_gain),
                        )
                        .into_element(),
                        chip("Set", move || {
                            let msg = match parse_gain(&gain_draft.get()) {
                                Some(v) => edit_and_reload("bt", "haptic_gain", &v, &cmds_gain),
                                None => "gain: 0.0-3.0".into(),
                            };
                            cell_gain.lock().unwrap().cfg_msg = msg;
                        })
                        .into_element(),
                        fix_chip(
                            "0.5",
                            "bt",
                            "haptic_gain",
                            "0.5",
                            cmds.clone(),
                            cell.clone(),
                        )
                        .into_element(),
                        fix_chip(
                            "1.0",
                            "bt",
                            "haptic_gain",
                            "1.0",
                            cmds.clone(),
                            cell.clone(),
                        )
                        .into_element(),
                        fix_chip(
                            "1.5",
                            "bt",
                            "haptic_gain",
                            "1.5",
                            cmds.clone(),
                            cell.clone(),
                        )
                        .into_element(),
                    ]),
                )
                .into_element(),
                knob_row(
                    "Haptics",
                    move || {
                        if status.get().haptics {
                            "on".to_owned()
                        } else {
                            "off".to_owned()
                        }
                    },
                    chips([
                        fix_chip("on", "bt", "haptics", "true", cmds.clone(), cell.clone()),
                        fix_chip("off", "bt", "haptics", "false", cmds.clone(), cell.clone()),
                    ]),
                )
                .into_element(),
                knob_row(
                    "PS button",
                    {
                        let m = read_ps_mode(
                            &std::fs::read_to_string(config_path().unwrap_or_default())
                                .unwrap_or_default(),
                        );
                        move || m.clone()
                    },
                    chips([
                        fix_chip("pass", "ps", "mode", "'pass'", cmds.clone(), cell.clone()),
                        fix_chip(
                            "swallow",
                            "ps",
                            "mode",
                            "'swallow'",
                            cmds.clone(),
                            cell.clone(),
                        ),
                    ]),
                )
                .into_element(),
                knob_row("Daemon", move || "background process".to_owned(), {
                    let r_cell = cell.clone();
                    chip("Restart", move || {
                        r_cell.lock().unwrap().cfg_msg = "daemon: restarting...".to_owned();
                        let t_cell = r_cell.clone();
                        std::thread::spawn(move || {
                            let msg = match restart_daemon() {
                                Ok(()) => "daemon: restarted (reconnecting...)".to_owned(),
                                Err(e) => format!("daemon restart FAILED: {e}"),
                            };
                            t_cell.lock().unwrap().cfg_msg = msg;
                        });
                    })
                })
                .into_element(),
                knob_row(
                    "Config file",
                    move || "hot reload within ~2 s".to_owned(),
                    chip("Reload now", move || {
                        cmds_reload.lock().unwrap().push_back(Cmd::Reload);
                    }),
                )
                .into_element(),
            ],
        ))
        .child(
            view()
                .flex_col()
                .gap(px(4.0))
                .child(
                    text(move || {
                        let m = cell.lock().unwrap().cfg_msg.clone();
                        m
                    })
                    .text_size(px(12.0))
                    .text_color(move || theme().muted_foreground),
                )
                .child(
                    text(move || reload_msg.get())
                        .text_size(px(12.0))
                        .text_color(move || theme().muted_foreground),
                )
                .child(
                    text(
                        "Restart-only: forward, forward_device, buffer_ms, bitrate,\n\
                         haptics start-up, no_mic, touch settings. Chords are live.\n\
                         PS mode applies the next time a game loads the shim.",
                    )
                    .text_size(px(12.0))
                    .text_color(move || theme().muted_foreground),
                ),
        )
}

fn chords_tab(
    chords: Signal<Vec<(String, String)>>,
    cell: CellRef,
    cmds: CmdQ,
) -> impl IntoElement {
    // Drafts for the 13 inputs live in a global (they survive `each`
    // rebuilding the tab's elements on every switch).
    let drafts = global::<Vec<String>>();
    drafts.update(|d| {
        if d.len() != CHORD_BUTTONS.len() {
            *d = vec![String::new(); CHORD_BUTTONS.len()];
        }
    });
    let mut rows = Vec::new();
    rows.push(
        text(
            "Bind buttons to actions. Empty input + Set = unbind.\n\
             Built-ins: mdrv:snip (Win+Shift+S snip), mdrv:shot (daemon\n\
             captures the whole screen), mdrv:shot-full, mdrv:clip-save,\n\
             mdrv:rec, mdrv:mouse-toggle, mdrv:vol-up/down (hold to\n\
             repeat), mdrv:mute, mdrv:play, mdrv:next, mdrv:prev,\n\
             mdrv:desktop, mdrv:task-view, mdrv:vd-left/right,\n\
             mdrv:dantetl-overlay/capture (drives the DanteTL app\n\
             directly over its pipe). Any combo:\n\
             keys:win+alt+g. shell:<command> runs via powershell. Edits\n\
             apply live. The \u{2699} chip adds per-binding hold-repeat\n\
             (@delay/repeat, ms) for volume keys.",
        )
        .text_size(px(12.0))
        .text_color(move || theme().muted_foreground)
        .into_element(),
    );
    // L2/R2 analog-trigger fire threshold ([chords].trigger_threshold,
    // percent of full pull; default 25).
    {
        let cell2 = cell.clone();
        let cmds2 = cmds.clone();
        let thr_draft = global::<String>();
        rows.push(
            knob_row(
                "trigger %",
                move || {
                    config_path()
                        .and_then(|p| std::fs::read_to_string(p).ok())
                        .as_deref()
                        .map(read_chords_threshold)
                        .unwrap_or_else(|| "25".to_owned())
                },
                chips([
                    num_input(
                        move || thr_draft.get().clone(),
                        move |val: &str| thr_draft.update(|d| *d = val.to_owned()),
                        "percent (1-100)",
                    )
                    .into_element(),
                    chip("Set", move || {
                        let msg = threshold_set_and_reload(thr_draft.get().trim(), &cmds2);
                        cell2.lock().unwrap().cfg_msg = msg;
                    })
                    .into_element(),
                ]),
            )
            .into_element(),
        );
    }
    // Per-binding hold-repeat drafts + expanded flag: (open, delay,
    // repeat) for each of the 13 rows.
    let adv = global::<Vec<(bool, String, String)>>();
    adv.update(|a| {
        if a.len() != CHORD_BUTTONS.len() {
            *a = vec![(false, String::new(), String::new()); CHORD_BUTTONS.len()];
        }
    });
    for (i, btn) in CHORD_BUTTONS.iter().enumerate() {
        // CHORD_BUTTONS is a const, so the string is 'static without leaks.
        let btn: &'static str = btn;
        let value_drafts = drafts.clone();
        let onchg_drafts = drafts.clone();
        let set_drafts = drafts.clone();
        let val_chords = chords.clone();
        let set_cell = cell.clone();
        let set_cmds = cmds.clone();
        let gear_adv = adv.clone();
        let gear_chords = chords.clone();
        let adv_cell = cell.clone();
        let adv_cmds = cmds.clone();
        let adv_apply = adv.clone();
        let adv_chords = chords.clone();
        let mut cells = vec![
            knob_row(
                btn,
                move || {
                    val_chords
                        .get()
                        .iter()
                        .find(|(k, _)| k == btn)
                        .map(|(_, a)| a.clone())
                        .unwrap_or_else(|| "unbound".to_owned())
                },
                chips([
                    num_input(
                        move || value_drafts.get()[i].clone(),
                        move |val: &str| onchg_drafts.update(|d| d[i] = val.to_owned()),
                        "action (empty = unbind)",
                    )
                    .into_element(),
                    chip("Set", move || {
                        let action = set_drafts.get()[i].trim().to_owned();
                        let msg = chord_set_and_reload(
                            btn,
                            if action.is_empty() {
                                None
                            } else {
                                Some(&action)
                            },
                            &set_cmds,
                        );
                        set_cell.lock().unwrap().cfg_msg = msg;
                    })
                    .into_element(),
                    chip("\u{2699}", move || {
                        // Seed the delay/repeat drafts from the current
                        // binding's @suffix each time the panel opens.
                        let opening = !gear_adv.get()[i].0;
                        if opening {
                            let cur = gear_chords
                                .get()
                                .iter()
                                .find(|(k, _)| k == btn)
                                .map(|(_, a)| a.clone())
                                .unwrap_or_default();
                            let (d0, r0) = match cur.rsplit_once('@') {
                                Some((_, sfx)) => match sfx.split_once('/') {
                                    Some((d, r)) => (d.to_owned(), r.to_owned()),
                                    None => (String::new(), sfx.to_owned()),
                                },
                                None => (String::new(), String::new()),
                            };
                            gear_adv.update(|a| {
                                a[i].0 = true;
                                a[i].1 = d0;
                                a[i].2 = r0;
                            });
                        } else {
                            gear_adv.update(|a| a[i].0 = false);
                        }
                    })
                    .into_element(),
                ]),
            )
            .into_element(),
        ];
        // Advanced panel, reactive: each() keyed on the open flag, so
        // toggling the gear rebuilds it while draft edits keep the same
        // key and the inputs keep focus while typing.
        let ea_adv = adv.clone();
        let cell_adv2 = adv_cell.clone();
        let cmds_adv2 = adv_cmds.clone();
        let adv2 = adv_apply.clone();
        let adv3 = adv_apply.clone();
        let adv4 = adv_apply.clone();
        let adv5 = adv_apply.clone();
        let adv6 = adv_apply.clone();
        let chords_apply = adv_chords.clone();
        cells.push(each(
            {
                let a = ea_adv.clone();
                move || vec![a.get()[i].0]
            },
            |open: &bool| *open,
            move |open: ReadSignal<bool>, _| -> AnyElement {
                if !open.get() {
                    return view().into_element();
                }
                // render_fn is Fn: re-clone the Arcs for each invocation
                // so the inner move closures can own them.
                let cell_adv2 = cell_adv2.clone();
                let cmds_adv2 = cmds_adv2.clone();
                view()
                    .flex_col()
                    .gap(px(6.0))
                    .p(px(8.0))
                    .rounded(move || theme().radius)
                    .border_1()
                    .border_color(move || card_border())
                    .bg(move || card_bg())
                    .child(
                        text("hold-repeat: @delay/repeat (ms); empty = off")
                            .text_size(px(11.0))
                            .text_color(move || theme().muted_foreground),
                    )
                    .child(chips([
                        num_input(
                            {
                                let a = adv2.clone();
                                move || a.get()[i].1.clone()
                            },
                            {
                                let a = adv3.clone();
                                move |val: &str| a.update(|s| s[i].1 = val.to_owned())
                            },
                            "delay ms",
                        )
                        .into_element(),
                        num_input(
                            {
                                let a = adv4.clone();
                                move || a.get()[i].2.clone()
                            },
                            {
                                let a = adv5.clone();
                                move |val: &str| a.update(|s| s[i].2 = val.to_owned())
                            },
                            "repeat ms",
                        )
                        .into_element(),
                        chip("Apply", move || {
                            let (d, r) = {
                                let s = adv6.get();
                                (s[i].1.trim().to_owned(), s[i].2.trim().to_owned())
                            };
                            let msg = if d.is_empty() && r.is_empty() {
                                "repeat: cleared (re-Set the action to drop @)".to_owned()
                            } else if d.parse::<u32>().map(|v| (1..=60000).contains(&v)) != Ok(true)
                                || r.parse::<u32>().map(|v| (1..=60000).contains(&v)) != Ok(true)
                            {
                                "repeat: need delay/repeat ms in 1-60000".to_owned()
                            } else {
                                let cur = chords_apply
                                    .get()
                                    .iter()
                                    .find(|(k, _)| k == btn)
                                    .map(|(_, a)| a.clone())
                                    .unwrap_or_default();
                                let base = cur
                                    .split_once('@')
                                    .map(|(b, _)| b.to_owned())
                                    .unwrap_or(cur);
                                if base.is_empty() || base == "unbound" {
                                    "repeat: bind an action first".to_owned()
                                } else {
                                    chord_set_and_reload(
                                        btn,
                                        Some(&format!("{base}@{d}/{r}")),
                                        &cmds_adv2,
                                    )
                                }
                            };
                            cell_adv2.lock().unwrap().cfg_msg = msg;
                        })
                        .into_element(),
                    ]))
                    .into_element()
            },
        ));
        rows.push(
            view()
                .flex_col()
                .gap(px(4.0))
                .children(cells)
                .into_element(),
        );
    }
    card("Chords \u{b7} hold PS + button", rows)
}

/// Shot toast look & placement ([capture].toast_opacity / toast_pos in
/// the config; the GUI reads both per shot, so Set applies from the
/// very next PS+Share - no reload, no restart). The shown values are
/// read once per tab mount.
fn appearance_tab(cell: CellRef, cmds: CmdQ) -> impl IntoElement {
    let drafts = global::<Vec<String>>();
    drafts.update(|d| {
        if d.len() != 2 {
            *d = vec![String::new(), String::new()];
        }
    });
    let cfg_now = config_path().and_then(|p| std::fs::read_to_string(p).ok());
    let cur_opacity = cfg_now
        .as_deref()
        .map(read_capture_toast_opacity)
        .unwrap_or(50);
    let cur_pos = cfg_now
        .as_deref()
        .map(read_capture_toast_pos)
        .unwrap_or_else(|| "top-left".to_owned());
    let mut rows = Vec::new();
    rows.push(
        text(
            "The card shown after PS+Share. Opacity 0-100 (the card \
             holds there, then fades out). Position: top|bottom + \
             left|center|right. Applies from the next shot.",
        )
        .text_size(px(12.0))
        .text_color(move || theme().muted_foreground)
        .into_element(),
    );
    let o_val = drafts.clone();
    let o_onchg = drafts.clone();
    let o_set = drafts.clone();
    let o_cell = cell.clone();
    let o_cmds = cmds.clone();
    rows.push(
        knob_row(
            "shot toast opacity %",
            move || {
                let d = o_val.get()[0].clone();
                if d.is_empty() {
                    format!("{cur_opacity}%")
                } else {
                    d
                }
            },
            chips([
                num_input(
                    move || o_val.get()[0].clone(),
                    move |val: &str| o_onchg.update(|d| d[0] = val.to_owned()),
                    "50",
                )
                .into_element(),
                chip("Set", move || {
                    let v = o_set.get()[0].trim().to_owned();
                    let msg = toast_set_and_reload(
                        "toast_opacity",
                        if v.is_empty() { None } else { Some(&v) },
                        &o_cmds,
                    );
                    o_cell.lock().unwrap().cfg_msg = msg;
                })
                .into_element(),
            ]),
        )
        .into_element(),
    );
    let p_val = drafts.clone();
    let p_onchg = drafts.clone();
    let p_set = drafts.clone();
    let p_cell = cell.clone();
    let p_cmds = cmds.clone();
    rows.push(
        knob_row(
            "shot toast position",
            move || {
                let d = p_val.get()[1].clone();
                if d.is_empty() { cur_pos.clone() } else { d }
            },
            chips([
                num_input(
                    move || p_val.get()[1].clone(),
                    move |val: &str| p_onchg.update(|d| d[1] = val.to_owned()),
                    "top-left",
                )
                .into_element(),
                chip("Set", move || {
                    let v = p_set.get()[1].trim().to_owned();
                    let msg = toast_set_and_reload(
                        "toast_pos",
                        if v.is_empty() { None } else { Some(&v) },
                        &p_cmds,
                    );
                    p_cell.lock().unwrap().cfg_msg = msg;
                })
                .into_element(),
            ]),
        )
        .into_element(),
    );
    card("Appearance \u{b7} shot toast", rows)
}

fn log_tab(logtail: Signal<String>) -> impl IntoElement {
    // Pause freezes the view (the capture ring keeps filling); Copy and
    // Save always use the live buffer. All three work without the daemon.
    let paused = signal(false);
    let frozen = signal(String::new());
    let saved = signal(String::new());
    let label_pause = paused.clone();
    let toggle = paused.clone();
    let freeze = frozen.clone();
    let snap = logtail.clone();
    let copy = logtail.clone();
    let save = logtail.clone();
    let shown = logtail.clone();
    let shown_frozen = frozen.clone();
    let paused_view = paused.clone();
    card(
        "Daemon log (last 200 lines)",
        [
            chips([
                chip(
                    move || if label_pause.get() { "Resume" } else { "Pause" },
                    move || {
                        let next = !toggle.get();
                        if next {
                            freeze.set(snap.get());
                        }
                        toggle.set(next);
                    },
                )
                .into_element(),
                chip("Copy", move || {
                    let _ = nsh_core::element::set_clipboard_text(copy.get());
                })
                .into_element(),
                chip("Save", move || {
                    saved.set(match log_dump_path() {
                        Some(p) => match std::fs::write(&p, save.get()) {
                            Ok(()) => format!("saved {}", p.display()),
                            Err(e) => format!("save failed: {e}"),
                        },
                        None => "save: LOCALAPPDATA unknown".to_owned(),
                    });
                })
                .into_element(),
                text(move || saved.get())
                    .text_size(px(11.0))
                    .text_color(move || theme().muted_foreground)
                    .into_element(),
            ])
            .into_element(),
            text(move || {
                if paused_view.get() {
                    shown_frozen.get()
                } else {
                    shown.get()
                }
            })
            .text_size(px(11.0))
            .text_color(move || theme().muted_foreground)
            .into_element(),
        ],
    )
}

/// Where the log tab's Save chip writes.
fn log_dump_path() -> Option<PathBuf> {
    std::env::var("LOCALAPPDATA")
        .ok()
        .map(|d| PathBuf::from(d).join("mdrv-ds").join("gui-log.txt"))
}

// ---------------------------------------------------------- app

#[component]
pub fn App() -> impl IntoElement {
    let status = signal(Status::default());
    let logtail = signal(String::new());
    let connected = signal(false);
    let reload_msg = signal(String::new());
    let tab = signal(Tab::Status);
    // theme mode: 0 = system, 1 = light, 2 = dark (u8 so it satisfies
    // signal's PartialEq bound without relying on foreign derives)
    let theme_mode = signal(0u8);
    let chords = signal(Vec::<(String, String)>::new());
    let cmds: CmdQ = Arc::new(Mutex::new(VecDeque::new()));
    let cell: CellRef = Arc::new(Mutex::new(Cell::default()));
    // The dashboard window's ref, filled when its content first builds;
    // the tray's Open and click handlers show and focus it.
    let win_slot: WinSlot = Arc::new(OnceLock::new());

    {
        let cell = cell.clone();
        let cmds = cmds.clone();
        std::thread::spawn(move || pipe_loop(cell, cmds));
    }

    // Window setup + first tray paint on the runtime thread.
    {
        let win_slot = win_slot.clone();
        let status = status.clone();
        let connected = connected.clone();
        let cmds = cmds.clone();
        let cell = cell.clone();
        spawn(async move {
            prepare_window();
            apply_tray(&win_slot, &status, &connected, &cmds, &cell);
        });
    }

    // 1 s sync: cell -> signals, chords re-read from config.toml, and a
    // tray refresh when the tray-facing state changed (tray is imperative).
    let tray_last = Arc::new(Mutex::new(String::new()));
    let cmds_tray = cmds.clone();
    {
        let status = status.clone();
        let logtail = logtail.clone();
        let connected = connected.clone();
        let reload_msg = reload_msg.clone();
        let chords = chords.clone();
        let cell = cell.clone();
        let tray_last = tray_last.clone();
        let win_slot = win_slot.clone();
        set_interval(Duration::from_secs(1), move || {
            let (s, log, conn, msg, chords_now) = {
                let mut c = cell.lock().unwrap();
                let chords_now = config_path()
                    .and_then(|p| std::fs::read_to_string(p).ok())
                    .map(|src| read_chords(&src))
                    .unwrap_or_default();
                c.chords = chords_now.clone();
                (
                    c.status.clone(),
                    c.log.clone(),
                    c.connected,
                    c.reload_msg.clone(),
                    chords_now,
                )
            };
            status.set(s.clone());
            logtail.set(log);
            connected.set(conn);
            reload_msg.set(msg);
            chords.set(chords_now);
            let want = tray_label(conn, &s);
            let sig = format!("{want}|{:?}|{}|{}", s.battery, s.haptics, s.touch_mode);
            let mut last = tray_last.lock().unwrap();
            if *last != sig {
                *last = sig;
                drop(last);
                apply_tray(&win_slot, &status, &connected, &cmds_tray, &cell);
            }
        });
    }

    let tab_for_bar = tab.clone();
    let status_panel = status.clone();
    let reload_panel = reload_msg.clone();
    let chords_panel = chords.clone();
    let logtail_panel = logtail.clone();

    // Model v2: the dashboard is a declared window, not the host — only a
    // real WindowRef's show/focus work from the tray (the host's are
    // no-ops). The slot fills on the content's first build, before any
    // tray click can land.
    let mut attrs = WindowAttributes::default();
    attrs.title = Some("mdrv-ds".into());
    attrs.close_on_press = Some(false);
    attrs.closable = Some(true);
    window()
        .id("dashboard")
        .kind(WindowKind::Normal)
        .default_size(Size {
            width: Points(420.0),
            height: Points(640.0),
        })
        .open(true)
        .attributes(attrs)
        .content({
            let win_slot = win_slot.clone();
            move || {
                let win = current_window();
                if win_slot.set(win.clone()).is_ok() {
                    // First build only (Fn closure rebuilds would stack
                    // handlers): the X - close_on_press is off, so it
                    // never actually closes - hides the dashboard and
                    // the tray keeps the app alive.
                    let w = win.clone();
                    win.on_close_press(move |_| w.hide());
                }
                // Fn closure: hand the tab switcher its own Arcs instead of
                // moving ours out.
                let cmds = cmds.clone();
                let cell = cell.clone();
                view()
                    .flex_1()
                    .flex_col()
                    .bg(move || theme().background)
                    .text_color(move || theme().foreground)
                    // Header: identity + daemon link + theme. Wraps so the
                    // chips are never clipped by the title on a narrow window.
                    .child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .w_full()
                            .items_center()
                            .gap(px(8.0))
                            .px(px(20.0))
                            .pt(px(10.0))
                            .pb(px(8.0))
                            .child(
                                view()
                                    .flex_col()
                                    .flex_shrink(1.0)
                                    .min_w(px(0.0))
                                    .gap(px(2.0))
                                    .child(
                                        text("mdrv-ds \u{b7} DualSense audio").text_size(px(15.0)),
                                    )
                                    .child(
                                        text(move || {
                                            if connected.get() {
                                                "daemon: connected".to_owned()
                                            } else {
                                                "daemon: not reachable".to_owned()
                                            }
                                        })
                                        .text_size(px(12.0))
                                        .text_color(move || theme().muted_foreground),
                                    ),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex_wrap()
                                    .justify_end()
                                    .gap(px(6.0))
                                    .child(chip(
                                        move || {
                                            format!(
                                                "theme: {}",
                                                match theme_mode.get() {
                                                    1 => "light",
                                                    2 => "dark",
                                                    _ => "system",
                                                }
                                            )
                                        },
                                        move || {
                                            let next = match theme_mode.get() {
                                                1 => (2u8, Appearance::Dark),
                                                2 => (0u8, Appearance::System),
                                                _ => (1u8, Appearance::Light),
                                            };
                                            theme_mode.set(next.0);
                                            set_color_scheme(next.1);
                                        },
                                    )),
                            ),
                    )
                    .child(tab_bar(tab_for_bar))
                    .child(
                        // `min_h(0)` + `w_full()` make the scroll size itself instead of
                        // growing past the window: without them the box collapsed in
                        // width or the card was cut with no scrollbar and no wheel.
                        //
                        // `scrollbar(true)` keeps a column for the bar, and our themed
                        // bar draws inside it; the view paints the page colour because
                        // that column is otherwise the bare window backdrop.
                        scroll()
                            .flex_1()
                            .w_full()
                            .min_h(px(0.0))
                            .scrollbar(true)
                            .bg(move || theme().background)
                            .child(
                                view()
                                    .flex_col()
                                    .w_full()
                                    .gap(px(12.0))
                                    .p(px(20.0))
                                    .child(each(
                                        move || vec![tab.get()],
                                        |t: &Tab| *t,
                                        move |t: ReadSignal<Tab>, _| -> AnyElement {
                                            match t.get() {
                                                Tab::Status => status_tab(
                                                    status_panel.clone(),
                                                    reload_panel.clone(),
                                                    cmds.clone(),
                                                    cell.clone(),
                                                )
                                                .into_element(),
                                                Tab::Chords => chords_tab(
                                                    chords_panel.clone(),
                                                    cell.clone(),
                                                    cmds.clone(),
                                                )
                                                .into_element(),
                                                Tab::Appearance => {
                                                    appearance_tab(cell.clone(), cmds.clone())
                                                        .into_element()
                                                }
                                                Tab::Log => {
                                                    log_tab(logtail_panel.clone()).into_element()
                                                }
                                            }
                                        },
                                    ))
                                    // A spacer child, not content padding: padding on the
                                    // scrolled view is dropped when the content is taller than
                                    // the viewport, so the card still ended flush on the frame.
                                    .child(view().w_full().h(px(12.0))),
                            ),
                    )
            }
        })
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
    assert!(upsert_toml_key(&out, "pads", "p1", "'other'").unwrap().contains("p1 = 'other'"));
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
    let src = "# c\n[chords]\nsouth = 'shell:hi'\n# east = 'no'\n\n[usb]\nvolume = 60\n";
    let chords = read_chords(src);
    assert_eq!(chords, vec![("south".to_owned(), "shell:hi".to_owned())]);
    assert!(read_chords("[bt]\nvolume = 30\n").is_empty());
}

#[test]
fn parse_volume_clamps_and_rejects_junk() {
    assert_eq!(parse_volume("100"), Some(100));
    assert_eq!(parse_volume("130"), Some(100));
    assert_eq!(parse_volume(" 40 "), Some(40));
    assert_eq!(parse_volume("abc"), None);
    assert_eq!(parse_volume("-1"), None);
}

#[test]
fn parse_gain_formats_float_and_clamps() {
    assert_eq!(parse_gain("1"), Some("1.00".to_owned()));
    assert_eq!(parse_gain("1.05"), Some("1.05".to_owned()));
    assert_eq!(parse_gain("3.5"), Some("3.00".to_owned()));
    assert_eq!(parse_gain("-1"), Some("0.00".to_owned()));
    assert_eq!(parse_gain("abc"), None);
}

#[test]
fn log_dump_path_is_named_gui_log() {
    if std::env::var("LOCALAPPDATA").is_ok() {
        let p = log_dump_path().expect("path");
        assert!(p.ends_with("gui-log.txt"));
    }
}

#[test]
fn pads_survive_the_wire() {
    let js = r#"{"pad":true,"jack":false,"bt_volume":0,"usb_volume":0,"forward":false,"haptics":false,"haptic_gain":1.0,"config_valid":true,"pads":[{"identity":"a","model":"dualsense","transport":"usb","battery":80,"charging":"charging","p1":true},{"identity":"b","model":"dualshock4","transport":"usb","battery":null,"charging":null,"p1":false}]}"#;
    let s: Status = serde_json::from_str(js).unwrap();
    assert_eq!(s.pads.len(), 2);
    assert!(s.pads[0].p1);
    assert_eq!(s.pads[0].model, "dualsense");
    assert_eq!(s.pads[0].battery, Some(80));
    assert_eq!(s.pads[1].model, "dualshock4");
    assert_eq!(s.pads[1].battery, None);
    assert!(!s.pads[1].p1);
    // Older daemons (protocol v1) send no pads at all.
    let old: Status = serde_json::from_str(
        r#"{"pad":true,"jack":false,"bt_volume":0,"usb_volume":0,"forward":false,"haptics":false,"haptic_gain":1.0,"config_valid":true}"#,
    )
    .unwrap();
    assert!(old.pads.is_empty());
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
