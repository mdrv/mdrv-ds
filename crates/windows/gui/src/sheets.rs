//! The panel over the screen: the menu, the help, a picker, a question,
//! a field. A panel traps the ring: its bands are the moment's until it
//! closes (Circle), L1 / R1 do nothing, and the footer lists its keys.
//! A panel with more than it can show scrolls (the wheel, and the
//! ring's moves reveal themselves); L2 / R2 page nothing.

use std::sync::Arc;

use mdrv_ds_kit::sheets::{Choice, Closer, closed, confirm, frame, heading, help, value};
use nsh_core::element::desktop::quit;
use nsh_core::prelude::*;

use crate::nav::{Picker, Sheet, SheetData};
use crate::ui::Ui;
use crate::widgets::{Bands, themed};
use crate::{CHORD_BUTTONS, Cmd, chord_set_and_reload};

/// Opens the picker of what PS + `button` does.
pub fn pick_action(ui: &Ui, button: &'static str) {
    ui.nav.open(SheetData::Picker {
        kind: Picker::Action,
        subject: button.to_owned(),
    });
}

/// The chord actions the daemon knows, with what they do.
const ACTIONS: [(&str, &str); 22] = [
    ("mdrv:shot", "Screenshot of the game window"),
    ("mdrv:snip", "Screenshot of a region"),
    ("mdrv:shot-full", "Screenshot of the whole screen"),
    ("mdrv:clip-save", "Save the last clip"),
    ("mdrv:rec", "Start or stop recording"),
    ("mdrv:gamebar", "Open the Xbox Game Bar"),
    ("mdrv:mouse-toggle", "Touchpad as a mouse: on or off"),
    ("mdrv:vol-up", "System volume up (hold to repeat)"),
    ("mdrv:vol-down", "System volume down (hold to repeat)"),
    ("mdrv:mute", "Mute the system volume"),
    ("mdrv:play", "Play or pause"),
    ("mdrv:next", "Next track"),
    ("mdrv:prev", "Previous track"),
    ("mdrv:desktop", "Show the desktop"),
    ("mdrv:task-view", "Task view"),
    ("mdrv:vd-left", "The desktop to the left"),
    ("mdrv:vd-right", "The desktop to the right"),
    ("mdrv:dantetl-overlay", "Dante overlay"),
    ("mdrv:dantetl-capture", "Dante capture"),
    ("mdrv:launcher", "The game launcher"),
    ("mdrv:pin", "Keep the game window on top"),
    ("mdrv:dashboard", "Show or hide this window"),
];

/// The presets of a chord's hold repeat: (delay ms, every ms).
const REPEATS: [(u32, u32); 3] = [(400, 140), (300, 120), (200, 80)];

/// One row of the menu: its title, its subtitle, and what it runs.
type MenuRow = (&'static str, &'static str, Arc<dyn Fn()>);

/// The panel over the body, with what it shows in the middle.
pub fn overlay(ui: Ui) -> AnyElement {
    view()
        .absolute()
        .size_full()
        .flex_row()
        .items_center()
        .justify_center()
        .bg(themed(|t| t.background.opacity(0.78)))
        .child(dynamic(move || panel(&ui)))
        .into_element()
}

fn panel(ui: &Ui) -> AnyElement {
    match ui.nav.sheet().get() {
        Some(Sheet::Menu) => menu(ui),
        Some(Sheet::Help) => help(&ui.nav),
        Some(Sheet::Picker) => picker(ui),
        Some(Sheet::Confirm) => confirm(&ui.nav),
        Some(Sheet::Value) => {
            let ui = ui.clone();
            let nav = ui.nav.clone();
            let value_input = ui.value_input;
            value(&nav, &value_input, move |m| ui.report(m))
        }
        None => closed(&ui.nav),
    }
}

/// The menu of a screen (Options).
fn menu(ui: &Ui) -> AnyElement {
    let mut b = Bands::new(0);
    let items: Vec<MenuRow> = vec![
        (
            "Help",
            "The keys, and what this screen holds.",
            Arc::new({
                let ui = ui.clone();
                move || {
                    ui.nav.close();
                    ui.help();
                }
            }),
        ),
        (
            "Take a screenshot",
            "The same as Share.",
            Arc::new({
                let ui = ui.clone();
                move || {
                    ui.nav.close();
                    ui.cmds.lock().unwrap().push_back(Cmd::Shot);
                }
            }),
        ),
        (
            "Hide the window",
            "The tray and the chords keep working.",
            Arc::new({
                let ui = ui.clone();
                move || {
                    ui.nav.close();
                    ui.hide();
                }
            }),
        ),
        (
            "Open the launcher",
            "The full-screen cover shelf (PS + Options when it is bound).",
            Arc::new(crate::open_launcher),
        ),
        (
            "Open the config file",
            "The knobs a screen does not show are written there.",
            Arc::new(crate::open_config_file),
        ),
        (
            "Quit mdrv-ds",
            "The dashboard and its tray leave; the daemon keeps running.",
            Arc::new(quit),
        ),
    ];
    let mut list = Vec::new();
    for (text, help, run) in items {
        list.push(
            Choice::new(text)
                .help(help)
                .height(40.0)
                .run(run)
                .mount(&ui.nav, &mut b),
        );
    }
    let close = Closer::new().mount(&ui.nav, &mut b);
    ui.nav.set_sheet_bands(0, b.take(), 1);
    let mut col = frame().child(heading("Menu"));
    for row in list {
        col = col.child(row);
    }
    col.child(close).into_element()
}

fn picker(ui: &Ui) -> AnyElement {
    let Some(SheetData::Picker { kind, subject }) = ui.nav.data() else {
        return closed(&ui.nav);
    };
    match kind {
        Picker::Action => actions(ui, &subject),
    }
}

/// What PS + `subject` (a chord button) does: every entry in one
/// scrollable panel, so a mouse reaches them all.
fn actions(ui: &Ui, subject: &str) -> AnyElement {
    let Some(button) = CHORD_BUTTONS.iter().copied().find(|b| *b == subject) else {
        return closed(&ui.nav);
    };
    let current = ui
        .chords
        .get()
        .into_iter()
        .find(|(b, _)| b == button)
        .map(|(_, a)| a)
        .unwrap_or_default();
    let base = current.split('@').next().unwrap_or_default().to_owned();
    let mut entries: Vec<(String, Option<String>)> =
        vec![("Nothing".to_owned(), Some(String::new()))];
    for (spec, what) in ACTIONS {
        entries.push((format!("{spec}   {what}"), Some(spec.to_owned())));
    }
    if !base.is_empty() {
        entries.push(("No hold repeat".to_owned(), Some(base.clone())));
        for (delay, every) in REPEATS {
            entries.push((
                format!("Repeat every {every} ms after {delay} ms"),
                Some(format!("{base}@{delay}/{every}")),
            ));
        }
    }
    entries.push(("Custom: type it (shell: or keys:)".to_owned(), None));
    let mut b = Bands::new(0);
    let mut rows = Vec::new();
    for (text, spec) in &entries {
        let here = spec.as_deref() == Some(current.as_str());
        let run: Arc<dyn Fn()> = match spec {
            None => {
                let ui = ui.clone();
                let current = current.clone();
                Arc::new(move || {
                    let cmds = ui.cmds.clone();
                    ui.nav.close();
                    ui.nav.open(SheetData::Value {
                        label: format!("PS + {button}").to_owned(),
                        value: current.clone(),
                        default: None,
                        save: Arc::new(move |typed| {
                            chord_set_and_reload(button, Some(typed.trim()), &cmds)
                        }),
                    });
                })
            }
            Some(spec) => {
                let ui = ui.clone();
                let spec = spec.clone();
                Arc::new(move || {
                    let msg = chord_set_and_reload(button, Some(spec.as_str()), &ui.cmds);
                    ui.nav.close();
                    ui.report(msg);
                    ui.refresh_chords();
                })
            }
        };
        let shown = if here {
            format!("> {text}")
        } else {
            text.clone()
        };
        let help = format!("PS + {button}: {text}.");
        rows.push(
            Choice::new(shown)
                .help(help)
                .height(34.0)
                .run(run)
                .mount(&ui.nav, &mut b),
        );
    }
    ui.nav.set_sheet_bands(0, b.take(), 1);
    // The panel fits the window: entries past it scroll, and the
    // ring's moves reveal their rows inside the scroller.
    let h = (rows.len() as f32 * 34.0 + 16.0).min(360.0);
    let mut list = scroll().h(px(h)).smooth_wheel(true);
    for row in rows {
        list = list.child(row);
    }
    frame()
        .child(heading(format!("PS + {button}")))
        .child(list)
        .into_element()
}
