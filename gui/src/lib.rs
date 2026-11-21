//! mdrv-ds GUI: tray-resident dashboard for the mdrv-ds-windows daemon.
//!
//! The window is the dashboard (hidden at start; opened from the tray).
//! A std::thread owns the blocking pipe I/O (`\\.\pipe\mdrv-ds`, JSON
//! lines v1) and writes into a `Cell`; the nsh runtime syncs signals
//! from that cell once a second (mdrv-oq's tick pattern), so no signal
//! is ever touched off the runtime thread.
//!
//! Knobs marked LIVE are applied by the daemon within ~2 s of the
//! reload command (the routing loop / BT sink re-read config.toml per
//! cycle). Structural knobs (forward_device, buffer_ms, bitrate,
//! chords, touch) need a daemon restart - this UI never pretends
//! otherwise and shows them as status-only rows.

use nsh_base::theme;
use nsh_core::desktop::{TrayTitleRun, WindowAttributes};
use nsh_core::element::desktop::{current_window, quit, set_tray, tray, MenuItem};
use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;
use serde::Deserialize;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const PIPE_NAME: &str = "\\\\.\\pipe\\mdrv-ds";
pub const PROTO: u32 = 1;

// ------------------------------------------------------------- wire

/// Mirror of the daemon's `mdrv_ds::pipe::Status` (protocol v1).
#[derive(Deserialize, Clone, Default, PartialEq)]
pub struct Status {
    pub pad: bool,
    #[serde(default)]
    pub transport: String,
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
    error: Option<String>,
    #[serde(default)]
    msg: Option<String>,
}

/// Everything the UI syncs once a second. The pipe thread produces,
/// the interval tick consumes; short locks only.
#[derive(Default)]
struct Cell {
    status: Status,
    log: String,
    connected: bool,
    reload_msg: String,
}

/// UI -> pipe-thread command queue. Never fails and survives
/// reconnects (unlike an mpsc whose Receiver dies with a session).
type CmdQ = Arc<Mutex<VecDeque<Cmd>>>;

enum Cmd {
    Reload,
}

#[native_module("mdrv-ds/native")]
fn native(registry: &mut Registry) {
    registry.register::<App>();
}

// ------------------------------------------------- config editing

/// Replaces `key = ...` with `key = value` inside `[section]`,
/// preserving every other line, all comments and formatting. `None` if
/// the section or the key is missing. `value` is the raw TOML literal
/// (`35`, `'auto'`, `true`, `1.0`).
fn set_toml_key(src: &str, section: &str, key: &str, value: &str) -> Option<String> {
    let mut out: Vec<String> = Vec::new();
    let mut in_section = false;
    let mut replaced = false;
    for line in src.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            if in_section && !replaced {
                return None; // section ended without the key
            }
            in_section = t[1..t.len() - 1].trim() == section;
            out.push(line.to_owned());
            continue;
        }
        if in_section && !replaced {
            if let Some(eq) = t.find('=') {
                if t[..eq].trim() == key {
                    let indent_len = line.len() - line.trim_start().len();
                    out.push(format!("{}{} = {}", &line[..indent_len], key, value));
                    replaced = true;
                    continue;
                }
            }
        }
        out.push(line.to_owned());
    }
    if !replaced {
        return None;
    }
    let trailing = if src.ends_with('\n') { "\n" } else { "" };
    Some(out.join("\n") + trailing)
}

fn config_path() -> Option<PathBuf> {
    std::env::var("APPDATA")
        .ok()
        .map(|a| PathBuf::from(a).join("mdrv-ds").join("config.toml"))
}

/// Writes the edit, then queues a `reload` so the daemon applies the
/// live subset within ~2 s.
fn edit_and_reload(section: &str, key: &str, value: &str, cmds: &CmdQ) {
    let Some(p) = config_path() else { return };
    let Ok(src) = std::fs::read_to_string(&p) else { return };
    let Some(next) = set_toml_key(&src, section, key, value) else { return };
    if std::fs::write(&p, next).is_ok() {
        cmds.lock().unwrap().push_back(Cmd::Reload);
    }
}

// --------------------------------------------------- pipe client

fn pipe_loop(cell: Arc<Mutex<Cell>>, cmds: CmdQ) {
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
        // Command pump: dies silently when the pipe breaks; a fresh one
        // is spawned on the next connect. 200 ms drain cadence is fine
        // for human-triggered reloads.
        if let Ok(mut writer) = file.try_clone() {
            let cmds = cmds.clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_millis(200));
                let Some(cmd) = cmds.lock().unwrap().pop_front() else {
                    continue;
                };
                let line = match cmd {
                    Cmd::Reload => format!("{{\"v\":{PROTO},\"cmd\":\"reload\"}}"),
                };
                if writeln!(writer, "{line}").and_then(|_| writer.flush()).is_err() {
                    break;
                }
            });
        }
        let reader = BufReader::new(file);
        for line in reader.lines() {
            let Ok(line) = line else { break };
            let Ok(p) = serde_json::from_str::<Pushed>(&line) else { continue };
            let mut c = cell.lock().unwrap();
            match p.event.as_str() {
                "status" => {
                    if let Some(s) = p.status {
                        c.status = s;
                    }
                    if let Some(log) = p.log {
                        c.log = log.join("\n");
                    }
                }
                "reload" => {
                    c.reload_msg = if p.ok == Some(false) {
                        format!("reload failed: {}", p.error.unwrap_or_default())
                    } else {
                        format!("reloaded: {}", p.applied.unwrap_or_default().join(", "))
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

/// Close must hide (the tray keeps running); the title bar never quits.
fn prepare_window() {
    let w = current_window();
    let mut attrs = WindowAttributes::default();
    attrs.close_on_press = Some(false);
    attrs.closable = Some(false);
    w.set(attrs);
    w.hide();
}

fn icon_svg(connected: bool, pad: bool) -> String {
    let bg = if connected { "#111827" } else { "#374151" };
    let fg = if pad { "#34d399" } else { "#9ca3af" };
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect x="4" y="4" width="56" height="56" rx="14" fill="{bg}"/><path d="M18 38v-6a14 14 0 0 1 28 0v6" stroke="{fg}" stroke-width="5" fill="none"/><rect x="14" y="36" width="9" height="14" rx="4" fill="{fg}"/><rect x="41" y="36" width="9" height="14" rx="4" fill="{fg}"/></svg>"##
    )
}

fn svg_data_uri(svg: &str) -> String {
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
    match (s.pad, s.transport.as_str()) {
        (true, "bt") => "connected (BT)".into(),
        (true, "usb") => "connected (USB)".into(),
        (true, _) => "connected".into(),
        (false, _) => "no pad".into(),
    }
}

fn tray_label(connected: bool, s: &Status) -> String {
    if !connected {
        "daemon off".into()
    } else if s.pad {
        format!("pad {}", s.transport)
    } else {
        "waiting".into()
    }
}

fn apply_tray(status: &Signal<Status>, connected: &Signal<bool>) {
    let s = status.get();
    let conn = connected.get();
    let label = tray_label(conn, &s);
    let run = TrayTitleRun::new(label.clone());
    let menu: Vec<MenuItem> = vec![
        MenuItem::new("Open").on_select(|| {
            let w = current_window();
            w.show();
            w.focus();
        }),
        MenuItem::new("Quit").on_select(quit),
    ];
    set_tray(
        tray()
            .icon(ImageSrc::from(svg_data_uri(&icon_svg(conn, s.pad))))
            .tooltip(format!("mdrv-ds \u{b7} {label}"))
            .title([run])
            .menu(menu)
            .on_click(|_| {
                let w = current_window();
                w.show();
                w.focus();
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

fn chip(
    label: impl IntoReactive<nsh_core::element::SharedString>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    view()
        .px(px(10.0))
        .py(px(4.0))
        .rounded(px(6.0))
        .bg(move || theme().secondary)
        .text_color(move || theme().secondary_foreground)
        .on_press(on_press)
        .child(text(label).text_size(px(13.0)))
}

fn knob_row(name: &'static str, controls: impl IntoElement) -> impl IntoElement {
    view()
        .flex_row()
        .w_full()
        .items_center()
        .justify_between()
        .child(
            text(name)
                .text_size(px(13.0))
                .text_color(move || theme().muted_foreground),
        )
        .child(controls)
}

fn chips(only: impl IntoIterator<Item = impl IntoElement>) -> impl IntoElement {
    let mut v = view().flex_row().gap(px(6.0));
    for c in only {
        v = v.child(c);
    }
    v
}

/// A chip that writes a fixed TOML literal and reloads.
fn fix_chip(
    label: &'static str,
    section: &'static str,
    key: &'static str,
    value: &'static str,
    cmds: CmdQ,
) -> impl IntoElement {
    chip(label, move || edit_and_reload(section, key, value, &cmds))
}

/// -5 / +5 volume chip; clamps 0-100 and reads the current value from
/// the status signal at press time.
fn vol_chip(
    label: &'static str,
    delta: i16,
    bt_side: bool,
    status: Signal<Status>,
    cmds: CmdQ,
) -> impl IntoElement {
    chip(label, move || {
        let cur = if bt_side {
            status.get().bt_volume
        } else {
            status.get().usb_volume
        };
        let next = (cur as i16 + delta).clamp(0, 100);
        edit_and_reload(
            if bt_side { "bt" } else { "usb" },
            "volume",
            &next.to_string(),
            &cmds,
        );
    })
}

// ---------------------------------------------------------- app

#[component]
pub fn App() -> impl IntoElement {
    let status = signal(Status::default());
    let logtail = signal(String::new());
    let connected = signal(false);
    let reload_msg = signal(String::new());
    let cmds: CmdQ = Arc::new(Mutex::new(VecDeque::new()));
    let cell = Arc::new(Mutex::new(Cell::default()));

    {
        let cell = cell.clone();
        let cmds = cmds.clone();
        std::thread::spawn(move || pipe_loop(cell, cmds));
    }

    // Window setup + first tray paint on the runtime thread.
    {
        let status = status.clone();
        let connected = connected.clone();
        spawn(async move {
            prepare_window();
            apply_tray(&status, &connected);
        });
    }

    // 1 s sync: cell -> signals, plus a tray refresh when the label
    // changed (the tray title/tooltip/icon are set imperatively).
    let tray_last = Arc::new(Mutex::new(String::new()));
    {
        let status = status.clone();
        let logtail = logtail.clone();
        let connected = connected.clone();
        let reload_msg = reload_msg.clone();
        let cell = cell.clone();
        let tray_last = tray_last.clone();
        set_interval(Duration::from_secs(1), move || {
            let (s, log, conn, msg) = {
                let c = cell.lock().unwrap();
                (
                    c.status.clone(),
                    c.log.clone(),
                    c.connected,
                    c.reload_msg.clone(),
                )
            };
            status.set(s.clone());
            logtail.set(log);
            connected.set(conn);
            reload_msg.set(msg);
            let want = tray_label(conn, &s);
            let mut last = tray_last.lock().unwrap();
            if *last != want {
                *last = want.clone();
                drop(last);
                apply_tray(&status, &connected);
            }
        });
    }

    view()
        .flex_1()
        .flex_col()
        .p_safe_area()
        .bg(move || theme().background)
        .text_color(move || theme().foreground)
        // Header: identity + daemon link + Hide.
        .child(
            view()
                .flex_row()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    view()
                        .flex_col()
                        .gap(px(2.0))
                        .child(text("mdrv-ds \u{b7} DualSense audio").text_size(px(15.0)))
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
                .child(chip("Hide", || {
                    current_window().hide();
                })),
        )
        .child(
            scroll().flex_1().child(
                view()
                    .flex_col()
                    .w_full()
                    .gap(px(10.0))
                    .p(px(20.0))
                    // ---- status (live from the pipe) ----
                    .child(text("Status").text_size(px(14.0)))
                    .child(row("Pad", move || pad_label(&status.get())))
                    .child(row("Jack", move || {
                        if status.get().jack {
                            "plugged".to_owned()
                        } else {
                            "unplugged".to_owned()
                        }
                    }))
                    .child(row("Route", move || status.get().route.clone()))
                    .child(row("BT volume", move || {
                        format!("{}%", status.get().bt_volume)
                    }))
                    .child(row("USB volume", move || {
                        format!("{}%", status.get().usb_volume)
                    }))
                    .child(row("Forward", move || {
                        let s = status.get();
                        if s.forward {
                            format!(
                                "on \u{2192} {} (device change = restart)",
                                s.forward_device
                            )
                        } else {
                            "off".to_owned()
                        }
                    }))
                    .child(row("Haptics", move || {
                        let s = status.get();
                        if s.haptics {
                            format!("on \u{b7} gain {:.2}", s.haptic_gain)
                        } else {
                            "off".to_owned()
                        }
                    }))
                    .child(row("Config", move || {
                        if status.get().config_valid {
                            "valid".to_owned()
                        } else {
                            "parse error \u{2014} fix config.toml".to_owned()
                        }
                    }))
                    // ---- knobs (daemon hot-applies within ~2 s) ----
                    .child(text("Knobs (applied live)").text_size(px(14.0)))
                    .child(knob_row(
                        "Route",
                        chips([
                            fix_chip("auto", "bt", "route", "'auto'", cmds.clone()),
                            fix_chip("jack", "bt", "route", "'jack'", cmds.clone()),
                            fix_chip("speaker", "bt", "route", "'speaker'", cmds.clone()),
                        ]),
                    ))
                    .child(knob_row(
                        "BT volume",
                        chips([
                            vol_chip("-5", -5, true, status.clone(), cmds.clone()),
                            vol_chip("+5", 5, true, status.clone(), cmds.clone()),
                        ]),
                    ))
                    .child(knob_row(
                        "USB volume",
                        chips([
                            vol_chip("-5", -5, false, status.clone(), cmds.clone()),
                            vol_chip("+5", 5, false, status.clone(), cmds.clone()),
                        ]),
                    ))
                    .child(knob_row(
                        "Haptic gain",
                        chips([
                            fix_chip("0.5", "bt", "haptic_gain", "0.5", cmds.clone()),
                            fix_chip("1.0", "bt", "haptic_gain", "1.0", cmds.clone()),
                            fix_chip("1.5", "bt", "haptic_gain", "1.5", cmds.clone()),
                        ]),
                    ))
                    .child(knob_row(
                        "Haptics",
                        chips([
                            fix_chip("on", "bt", "haptics", "true", cmds.clone()),
                            fix_chip("off", "bt", "haptics", "false", cmds.clone()),
                        ]),
                    ))
                    .child(knob_row(
                        "Config file",
                        chip("Reload now", move || {
                            cmds.lock().unwrap().push_back(Cmd::Reload);
                        }),
                    ))
                    .child(
                        text(move || reload_msg.get())
                            .text_size(px(12.0))
                            .text_color(move || theme().muted_foreground),
                    )
                    // ---- structural (restart required) ----
                    .child(text("Restart-only knobs").text_size(px(14.0)))
                    .child(
                        text(
                            "forward, forward_device, buffer_ms, bitrate, haptics start-up,\n\
                             no_mic, chords and touch settings apply only after a daemon\n\
                             restart (they are baked into the audio threads at spawn).",
                        )
                        .text_size(px(12.0))
                        .text_color(move || theme().muted_foreground),
                    )
                    // ---- daemon log tail ----
                    .child(text("Daemon log").text_size(px(14.0)))
                    .child(
                        text(move || logtail.get())
                            .text_size(px(11.0))
                            .text_color(move || theme().muted_foreground),
                    ),
            ),
        )
}

// --------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::set_toml_key;

    const CFG: &str = "[bt]\nroute = 'auto'\nvolume = 30\n\n[usb]\nvolume = 60\n";

    #[test]
    fn replaces_int_in_section() {
        let out = set_toml_key(CFG, "bt", "volume", "35").unwrap();
        assert!(out.contains("volume = 35"));
        assert!(out.contains("volume = 60")); // usb untouched
        assert!(out.contains("route = 'auto'")); // neighbours untouched
    }

    #[test]
    fn replaces_quoted_string() {
        let out = set_toml_key(CFG, "bt", "route", "'jack'").unwrap();
        assert!(out.contains("route = 'jack'"));
        assert!(out.contains("volume = 30"));
    }

    #[test]
    fn usb_edit_leaves_bt() {
        let out = set_toml_key(CFG, "usb", "volume", "55").unwrap();
        assert!(out.contains("volume = 30"));
        assert!(out.contains("volume = 55"));
    }

    #[test]
    fn missing_key_is_none() {
        assert!(set_toml_key(CFG, "bt", "nope", "1").is_none());
    }

    #[test]
    fn missing_section_is_none() {
        assert!(set_toml_key(CFG, "mouse", "volume", "1").is_none());
    }

    #[test]
    fn preserves_comments_and_trailing_newline() {
        let src = "[bt]\n# my comment\nvolume = 30\n";
        let out = set_toml_key(src, "bt", "volume", "31").unwrap();
        assert_eq!(out, "[bt]\n# my comment\nvolume = 31\n");
    }
}
