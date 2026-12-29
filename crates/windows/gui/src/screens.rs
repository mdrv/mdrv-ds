//! The screens: one per tab of the strip, each built as a single page
//! that scrolls (the wheel, the right stick, the ring's auto-reveal);
//! L2 / R2 page nothing. A screen lists its bands (the places the ring
//! stops) as it is built and hands them to the navigation. It is built
//! again when what it lists changed (the pads, the chords, a knob of
//! the config file); a value it shows reads a signal, so that alone
//! never builds it again.

use std::path::PathBuf;
use std::sync::Arc;

use nsh_core::prelude::*;

use crate::nav::{CellSpec, NavKey, Sheet, Tab};
use crate::sheets;
use crate::ui::{NOTICE_FRESH, Ui};
use crate::widgets::{
    Action, Bands, Ctx, Cycle, ERROR, Item, OK, Swatch, Toggle, Unavailable, WARN, banner, chevron,
    colored, keycap, label, meter, themed, tile, title_button,
};
use crate::{CHORD_BUTTONS, Cmd, PadSnapshot, Status, restart_daemon, toast_set_and_reload};
use mdrv_ds_kit::number_input::NumberInput;
use nsh_base::theme;

/// What a screen holds, for the help panel.
pub fn tab_help(tab: Tab) -> &'static str {
    match tab {
        Tab::Now => "Now: the state of the pads and the knobs changed mid-game.",
        Tab::Audio => "Audio: what the pad plays, and where its headset sound goes.",
        Tab::Chords => "Chords: what PS + a button does while a game has the pad.",
        Tab::Input => "Input: the touchpad as a mouse, and what the PS button does.",
        Tab::Pads => "Pads: who is player 1, and each pad's light, name and link.",
        Tab::System => "System: the daemon, the config file, the log and the theme.",
    }
}

/// Where the log's Save writes.
pub(crate) fn log_dump_path() -> Option<PathBuf> {
    std::env::var("LOCALAPPDATA")
        .ok()
        .map(|d| PathBuf::from(d).join("mdrv-ds").join("gui-log.txt"))
}

/// The whole dashboard: the title row, the strip, the screen (and the
/// panel over it), the footer.
pub fn dashboard(ui: Ui) -> impl IntoElement {
    view()
        .flex_1()
        .flex_col()
        .bg(themed(|t| t.background))
        .text_color(themed(|t| t.foreground))
        .child(header(&ui))
        .child(strip(&ui))
        .child(body(&ui))
        .child(footer(&ui))
}

/// The title row is the window's drag region (so the window has no
/// system frame); its buttons are the window's controls.
fn header(ui: &Ui) -> View {
    let connected = ui.connected.clone();
    view()
        .flex_row()
        .items_center()
        .flex_shrink(0.0)
        .h(px(44.0))
        .pl(px(14.0))
        .pr(px(8.0))
        .gap(px(10.0))
        .window_drag(true)
        .child(label("mdrv-ds", 15.0, false))
        .child(
            view()
                .flex_none()
                .w(px(8.0))
                .h(px(8.0))
                .rounded_full()
                .bg(move || if connected.get() { OK } else { ERROR }),
        )
        .child(label(
            move || {
                if connected.get() {
                    SharedString::from("daemon")
                } else {
                    SharedString::from("daemon not running")
                }
            },
            12.0,
            true,
        ))
        .child(view().flex_1().min_w(px(0.0)).h_full())
        .child(title_button("\u{2014}", {
            let ui = ui.clone();
            move || ui.minimize()
        }))
        .child(title_button("\u{2715}", {
            let ui = ui.clone();
            move || ui.hide()
        }))
}

/// The strip: L1 at its left end, the tabs, R1 at its right end. The
/// tabs take a press of the pointer; the pad never stops on them.
fn strip(ui: &Ui) -> View {
    let mut tabs = view()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(2.0));
    for tab in Tab::ALL {
        tabs = tabs.child(tab_chip(tab, ui));
    }
    view()
        .flex_row()
        .items_center()
        .flex_shrink(0.0)
        .h(px(40.0))
        .px(px(10.0))
        .gap(px(8.0))
        .child(cap_button(ui, "L1", NavKey::L1))
        .child(tabs)
        .child(cap_button(ui, "R1", NavKey::R1))
}

fn tab_chip(tab: Tab, ui: &Ui) -> View {
    let on = {
        let ui = ui.clone();
        move || ui.nav.tab().get() == tab
    };
    view()
        .flex_row()
        .items_center()
        .justify_center()
        .h(px(26.0))
        .px(px(12.0))
        .rounded(px(8.0))
        .bg({
            let on = on.clone();
            move || {
                if on() {
                    theme().primary
                } else {
                    AdaptiveColor::TRANSPARENT
                }
            }
        })
        .hover(|s| s.bg(crate::hover_bg()))
        .cursor(Cursor::Pointer)
        .on_press({
            let ui = ui.clone();
            move || ui.nav.go_tab(tab)
        })
        .focusable(false)
        .child(colored(tab.label(), 13.0, {
            let on = on.clone();
            move || {
                if on() {
                    theme().primary_foreground
                } else {
                    theme().foreground
                }
            }
        }))
}

/// The screen of the moment, and the panel over it while one is open.
fn body(ui: &Ui) -> View {
    let open = {
        let ui = ui.clone();
        move || ui.nav.sheet().get().is_some()
    };
    view()
        .relative()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .child(screen(ui.clone()))
        .child(when(open, {
            let ui = ui.clone();
            move || sheets::overlay(ui.clone())
        }))
}

/// One mouse-clickable entry of the footer's legend. Every press feeds a
/// pad key to [`Ui::key`], so the mouse does exactly what the pad button
/// would do (the ring moves, panels open, the window hides — one path).
enum Hint {
    /// A keycap and what it does; pressing them presses that pad key.
    Key(&'static str, &'static str, NavKey),
    /// Two caps sharing one caption: the adjust arrows, the L2 / R2 ±5.
    Pair(&'static str, NavKey, &'static str, NavKey, &'static str),
    /// The four directions, drawn in the pad's own shape.
    Move,
}

/// A legend entry: the keycap and its caption take a press together.
fn hint_button(ui: &Ui, key: &'static str, does: &'static str, k: NavKey) -> View {
    view()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .flex_shrink(0.0)
        .rounded(px(6.0))
        .hover(|s| s.bg(crate::hover_bg()))
        .cursor(Cursor::Pointer)
        .on_press({
            let ui = ui.clone();
            move || ui.key(k)
        })
        .focusable(false)
        .child(keycap(key))
        .child(label(does, 12.0, false))
}

/// A bare keycap that takes a press (the strip's L1 / R1, the pairs).
fn cap_button(ui: &Ui, key: &'static str, k: NavKey) -> View {
    view()
        .flex_shrink(0.0)
        .rounded(px(5.0))
        .hover(|s| s.bg(crate::hover_bg()))
        .cursor(Cursor::Pointer)
        .on_press({
            let ui = ui.clone();
            move || ui.key(k)
        })
        .focusable(false)
        .child(keycap(key))
}

/// One cap of the direction cluster: small, so the pad fits the footer.
fn small_cap(ui: &Ui, key: &'static str, k: NavKey) -> View {
    view()
        .flex_row()
        .items_center()
        .justify_center()
        .flex_shrink(0.0)
        .w(px(18.0))
        .h(px(16.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(themed(|t| t.border))
        .bg(themed(|t| t.card))
        .hover(|s| s.bg(crate::hover_bg()))
        .cursor(Cursor::Pointer)
        .on_press({
            let ui = ui.clone();
            move || ui.key(k)
        })
        .focusable(false)
        .child(label(key, 10.0, false))
}

/// The four directions in the pad's own shape: up above, left, down and
/// right under it (each cap takes its own press).
fn move_cluster(ui: &Ui) -> View {
    let spacer = || view().w(px(18.0));
    view()
        .flex_col()
        .items_center()
        .gap(px(2.0))
        .flex_shrink(0.0)
        .child(
            view()
                .flex_row()
                .gap(px(2.0))
                .child(spacer())
                .child(small_cap(ui, "\u{2191}", NavKey::Up)),
        )
        .child(
            view()
                .flex_row()
                .gap(px(2.0))
                .child(small_cap(ui, "\u{2190}", NavKey::Left))
                .child(small_cap(ui, "\u{2193}", NavKey::Down))
                .child(small_cap(ui, "\u{2192}", NavKey::Right)),
        )
}

/// The footer lists the keys of the moment; at its right, who is P1.
fn footer(ui: &Ui) -> View {
    let keys = {
        let ui = ui.clone();
        move || {
            // Read here, so the row is made again when they change.
            let _ = ui.nav.sheet().get();
            let _ = ui.nav.path().get();
            let _ = ui.nav.detail().get();
            let _ = ui.note_beat.get();
            let mut row = view()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .overflow_hidden();
            // A fresh answer stands in for the hints for a moment;
            // the 1 s beat brings the hints back on its own.
            let note = ui.notice.get();
            let fresh = ui
                .notice_at
                .get()
                .is_some_and(|at| at.elapsed().as_secs_f32() <= NOTICE_FRESH);
            if fresh && !note.is_empty() {
                row = row.child(label(move || note.clone(), 12.0, false));
            } else {
                for hint in hints(&ui) {
                    match hint {
                        Hint::Key(key, does, k) => {
                            row = row.child(hint_button(&ui, key, does, k));
                        }
                        Hint::Pair(a, ak, b, bk, does) => {
                            row = row
                                .child(cap_button(&ui, a, ak))
                                .child(cap_button(&ui, b, bk))
                                .child(label(does, 12.0, false));
                        }
                        Hint::Move => row = row.child(move_cluster(&ui)),
                    }
                }
            }
            row
        }
    };
    let status = ui.status.clone();
    view()
        .flex_row()
        .items_center()
        .flex_shrink(0.0)
        .h(px(36.0))
        .px(px(12.0))
        .gap(px(10.0))
        .border_t_1()
        .border_color(crate::card_border())
        .child(dynamic(keys))
        .child(view().flex_1().min_w(px(0.0)))
        .child(label(
            move || SharedString::from(p1_line(&status.get())),
            12.0,
            true,
        ))
}

/// The keys of the moment and what they do, each entry clickable: a press
/// feeds the pad key to the nav. Nothing pages any more, so there is no
/// "Page" hint; adjust cells keep L2 / R2 for ±5.
fn hints(ui: &Ui) -> Vec<Hint> {
    let mut v = Vec::new();
    // PlayStation layout (the default): ○ selects, ✕ goes back. Off: the
    // Xbox layout, ✕ selects and ○ goes back. The daemon swaps the pad's
    // physical buttons for that knob; the GUI only picks the glyphs here —
    // the nav keys stand for the actions themselves.
    let circle_confirm = ui.knobs.get().circle_confirm;
    let (choose, back) = if circle_confirm {
        ("\u{25cb}", "\u{2715}")
    } else {
        ("\u{2715}", "\u{25cb}")
    };
    if let Some(kind) = ui.nav.sheet().get() {
        if kind == Sheet::Value {
            v.push(Hint::Key("\u{23ce}", "Save", NavKey::Confirm));
            v.push(Hint::Key(back, "Cancel", NavKey::Circle));
            return v;
        }
        v.push(Hint::Move);
        v.push(Hint::Key(choose, "Choose", NavKey::Confirm));
        v.push(Hint::Key(back, "Close", NavKey::Circle));
        return v;
    }
    let cell = ui.nav.cell();
    if cell.as_ref().is_some_and(|c| c.adjust.is_some()) {
        v.push(Hint::Pair(
            "\u{2190}",
            NavKey::Left,
            "\u{2192}",
            NavKey::Right,
            "Adjust",
        ));
        v.push(Hint::Pair("L2", NavKey::L2, "R2", NavKey::R2, "\u{00b1}5"));
    } else {
        v.push(Hint::Move);
        if cell.as_ref().is_some_and(|c| c.confirm.is_some()) {
            v.push(Hint::Key(choose, "Select", NavKey::Confirm));
        }
    }
    v.push(Hint::Key(
        back,
        if ui.nav.detail().get().is_some() {
            "Back"
        } else {
            "Hide"
        },
        NavKey::Circle,
    ));
    v.push(Hint::Key("\u{25b3}", "Help", NavKey::Triangle));
    v.push(Hint::Key("\u{2261}", "Menu", NavKey::Options));
    v
}

/// The screen of the moment, made again when the tab, the page, the
/// The screen of the moment, made again when the tab, the detail or
/// one of the lists it is built from changes.
fn screen(ui: Ui) -> AnyElement {
    dynamic(move || {
        let ui = ui.clone();
        // The rows are built again below, so their bands' row refs (the
        // reveal's targets) are noted fresh as they register.
        ui.nav.reset_row_refs();
        let tab = ui.nav.tab().get();
        let detail = ui.nav.detail().get();
        let _ = ui.pads_sig.get();
        let _ = ui.knobs.get();
        let _ = ui.pad_cmds.get();
        let _ = ui.disarm_pad.get();
        let column = match tab {
            Tab::Now => now(&ui),
            Tab::Audio => audio(&ui),
            Tab::Chords => chords(&ui),
            Tab::Input => input(&ui),
            Tab::Pads => pads(&ui, detail.as_deref()),
            Tab::System => system(&ui),
        };
        scroll_page(&ui, column).into_element()
    })
}

/// The column a screen is: the stack its rows land in, one under the
/// other. [`scroll_page`] puts it in the page's scroller.
fn column() -> View {
    view()
        .w_full()
        .flex_col()
        .gap(px(6.0))
        .px(px(14.0))
        .py(px(8.0))
}

/// The page a screen is: its column inside a scroller, so a window too
/// short for the page scrolls it instead of clipping it. The wheel is
/// the scroller's own (native on the desktops, hover-driven); the
/// right stick reaches it through [`Ui::key`] with the ref, and a key
/// that moves the ring reveals its row the same way. `on_scroll`
/// keeps the app's copy of where the scroller stands (`scroll_offset`
/// and friends), so the stick steps from where the wheel left it.
fn scroll_page(ui: &Ui, column: View) -> View {
    // A build makes the page again: it stands at its top until moved,
    // so the app's copy starts there too.
    ui.scroll_offset.set(0.0);
    ui.scroll_content.set(0.0);
    ui.scroll_viewport.set(0.0);
    let on_scroll = {
        let ui = ui.clone();
        move |e: &ScrollEvent| {
            ui.scroll_offset.set(e.offset.y.0);
            ui.scroll_content.set(e.content_size.height.0);
            ui.scroll_viewport.set(e.size.height.0);
        }
    };
    view()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .overflow_hidden()
        .child(
            scroll()
                .flex_1()
                .smooth_wheel(true)
                .element_ref(&ui.scroller)
                .on_scroll(on_scroll)
                .child(column),
        )
}

/// A row of read-only tiles (the ring never stops on them).
fn tiles(children: Vec<View>) -> View {
    let mut row = view().flex_row().flex_shrink(0.0).gap(px(8.0));
    for c in children {
        row = row.child(c);
    }
    row
}

fn model_title(model: &str) -> &'static str {
    match model {
        "dualsense" => "DualSense",
        "dualshock4" => "DualShock 4",
        _ => "Pad",
    }
}

fn transport_title(transport: &str) -> &'static str {
    match transport {
        "usb" => "USB",
        "bt" => "Bluetooth",
        _ => "",
    }
}

/// A battery's state from its charge alone.
fn charge(pct: u8) -> &'static str {
    match pct {
        40.. => "ok",
        15.. => "warn",
        _ => "error",
    }
}

/// Who is P1, for the footer.
fn p1_line(s: &Status) -> String {
    if !s.pad {
        return "No pad".to_owned();
    }
    let model = if s.model.is_empty() {
        "Pad"
    } else {
        model_title(&s.model)
    };
    match transport_title(&s.transport) {
        "" => format!("P1  {model}"),
        t => format!("P1  {model}  {t}"),
    }
}

/// A row that changes a whole number the config file holds: the arrows
/// step it, a drag on the row scrubs it, a click on the value types it.
#[allow(clippy::too_many_arguments)]
fn count(
    ui: &Ui,
    b: &mut Bands,
    band: usize,
    text: &'static str,
    help: &str,
    get: fn(&crate::ui::Knobs) -> u64,
    unit: &'static str,
    range: (u64, u64),
    step: u64,
    write: fn(&Ui, u64),
) -> View {
    let k = ui.knobs.clone();
    let value = {
        let k = k.clone();
        move || SharedString::from(format!("{}{unit}", get(&k.get())))
    };
    let ui_change = ui.clone();
    let ui_click = ui.clone();
    NumberInput::new(text)
        .help(help)
        .value(value)
        .anchor(move || get(&k.get()) as f64)
        .range(range.0 as f64, range.1 as f64)
        .step(step as f64)
        .format(move |at: f64| SharedString::from(format!("{}{unit}", at.round() as u64)))
        .on_change(move |at: f64| {
            let now = get(&k.get());
            let next = (at.round() as i64).clamp(range.0 as i64, range.1 as i64);
            if next != now as i64 {
                write(&ui_change, next as u64);
            }
        })
        .click(move || {
            let now = get(&k.get());
            let default = get(&crate::ui::Knobs::default()).to_string();
            let ui_save = ui_click.clone();
            let ui_open = ui_click.clone();
            #[allow(clippy::arc_with_non_send_sync)]
            let save: Arc<dyn Fn(&str) -> String> = Arc::new(move |typed| {
                let typed = typed.trim();
                if typed.is_empty() {
                    return "Type a number.".to_owned();
                }
                let Ok(next) = typed.parse::<u64>() else {
                    return format!("{typed} is not a number.");
                };
                let next = next.clamp(range.0, range.1);
                if next != get(&k.get()) {
                    write(&ui_save, next);
                }
                String::new()
            });
            ui_open.nav.open_at(
                crate::nav::SheetData::Value {
                    label: text.to_owned(),
                    value: now.to_string(),
                    default: Some(default),
                    save,
                },
                0,
            );
        })
        .band(band)
        .mount(&ui.nav, b)
}

/// A row that changes an amount with two decimals the config file
/// holds: the arrows step it, a drag on the row scrubs it, a click on
/// the value types it.
#[allow(clippy::too_many_arguments)]
fn amount(
    ui: &Ui,
    b: &mut Bands,
    band: usize,
    text: &'static str,
    help: &str,
    get: fn(&crate::ui::Knobs) -> f64,
    range: (f64, f64),
    step: f64,
    write: fn(&Ui, String),
) -> View {
    let k = ui.knobs.clone();
    let value = {
        let k = k.clone();
        move || SharedString::from(format!("{:.2}", get(&k.get())))
    };
    let ui_change = ui.clone();
    let ui_click = ui.clone();
    NumberInput::new(text)
        .help(help)
        .value(value)
        .anchor(move || get(&k.get()))
        .range(range.0, range.1)
        .step(step)
        .format(move |at: f64| SharedString::from(format!("{at:.2}")))
        .on_change(move |at: f64| {
            let now = get(&k.get());
            let next = at.clamp(range.0, range.1);
            if (next - now).abs() > 1e-9 {
                write(&ui_change, format!("{next:.2}"));
            }
        })
        .click(move || {
            let now = get(&k.get());
            let default = format!("{:.2}", get(&crate::ui::Knobs::default()));
            let ui_save = ui_click.clone();
            let ui_open = ui_click.clone();
            #[allow(clippy::arc_with_non_send_sync)]
            let save: Arc<dyn Fn(&str) -> String> = Arc::new(move |typed| {
                let typed = typed.trim();
                if typed.is_empty() {
                    return "Type a number.".to_owned();
                }
                let Ok(next) = typed.parse::<f64>() else {
                    return format!("{typed} is not a number.");
                };
                let next = next.clamp(range.0, range.1);
                if (next - get(&k.get())).abs() > 1e-9 {
                    write(&ui_save, format!("{next:.2}"));
                }
                String::new()
            });
            ui_open.nav.open_at(
                crate::nav::SheetData::Value {
                    label: text.to_owned(),
                    value: format!("{now:.2}"),
                    default: Some(default),
                    save,
                },
                0,
            );
        })
        .band(band)
        .mount(&ui.nav, b)
}

// -------------------------------------------------------------- Now
fn now(ui: &Ui) -> View {
    let mut b = Bands::new(0);
    let s = ui.status.clone();
    let c = ui.connected.clone();
    let pad = {
        let s = s.clone();
        move || {
            let s = s.get();
            if !s.pad {
                return SharedString::from("No pad");
            }
            SharedString::from(match transport_title(&s.transport) {
                "" => model_title(&s.model).to_owned(),
                t => format!("{} {t}", model_title(&s.model)),
            })
        }
    };
    let pad_state = {
        let s = s.clone();
        move || {
            if s.get().pad { "ok" } else { "" }
        }
    };
    let battery = {
        let s = s.clone();
        move || SharedString::from(crate::battery_label(&s.get()))
    };
    let battery_state = {
        let s = s.clone();
        move || {
            let s = s.get();
            if s.pad {
                charge(s.battery.unwrap_or(0))
            } else {
                ""
            }
        }
    };
    let daemon = {
        let c = c.clone();
        move || {
            if c.get() {
                SharedString::from("Connected")
            } else {
                SharedString::from("Not running")
            }
        }
    };
    let daemon_state = {
        let c = c.clone();
        move || {
            if c.get() { "ok" } else { "error" }
        }
    };
    let config = {
        let s = s.clone();
        move || {
            if s.get().config_valid {
                SharedString::from("Valid")
            } else {
                SharedString::from("Has an error")
            }
        }
    };
    let config_state = {
        let s = s.clone();
        move || {
            if s.get().config_valid { "ok" } else { "error" }
        }
    };
    let top = tiles(vec![
        tile("Pad", pad, pad_state),
        tile("Battery", battery, battery_state),
        tile("Daemon", daemon, daemon_state),
        tile("Config", config, config_state),
    ]);
    // P1's lightbar color as a compact accent strip under the tiles.
    let accent = ui.pads().into_iter().find(|p| p.p1).map(|p| {
        let c = pad_color_rgb(&p);
        let title = pad_color_title(&p);
        view()
            .flex_row()
            .items_center()
            .flex_shrink(0.0)
            .gap(px(8.0))
            .h(px(26.0))
            .px(px(10.0))
            .rounded(px(7.0))
            .border_1()
            .border_color(themed(|t| t.border))
            .bg(themed(|t| t.card))
            .child(
                view()
                    .flex_none()
                    .w(px(12.0))
                    .h(px(12.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(themed(|t| t.border))
                    .bg(AdaptiveColor::rgb(c, c)),
            )
            .child(label(format!("Player 1 light: {title}"), 12.0, false))
    });

    let mouse = Cycle::new("Mouse mode")
        .help(
            "How the touchpad moves the pointer while mouse mode is on (PS + R3): \
             following the finger, or mapped onto the desktop.",
        )
        .choices(&["Relative", "Absolute"])
        .at({
            let k = ui.knobs.clone();
            move || usize::from(k.get().touch_mode == "absolute")
        })
        .pick({
            let ui = ui.clone();
            move |at: usize| {
                ui.edit(
                    "daemon",
                    "touch_mode",
                    if at == 1 { "'absolute'" } else { "'relative'" },
                )
            }
        })
        .mount(&ui.nav, &mut b);
    let haptics = Toggle::new("Haptics")
        .help(
            "The pad's rumble while a game runs. It starts when the audio link \
             to the pad is made again.",
        )
        .at({
            let k = ui.knobs.clone();
            move || k.get().bt_haptics
        })
        .flip({
            let ui = ui.clone();
            let k = ui.knobs.clone();
            move || {
                ui.edit(
                    "bt",
                    "haptics",
                    if k.get().bt_haptics { "false" } else { "true" },
                )
            }
        })
        .mount(&ui.nav, &mut b);
    let band = b.band();
    let gain = amount(
        ui,
        &mut b,
        band,
        "Haptic gain",
        "How hard the haptics hit: 0 to 3 times.",
        |k| k.bt_gain,
        (0.0, 3.0),
        0.05,
        |ui, v| ui.edit("bt", "haptic_gain", &v),
    );
    let band = b.band();
    let headset = count(
        ui,
        &mut b,
        band,
        "Headset volume",
        "The pad's headset loudness, 0 to 100. The game's own volume \
         control stacks on top.",
        |k| k.bt_volume,
        "%",
        (0, 100),
        1,
        |ui, v| ui.edit("bt", "volume", &v.to_string()),
    );
    let band = b.band();
    let usb = count(
        ui,
        &mut b,
        band,
        "USB volume cap",
        "The most the pad's speaker and headset amp gives over USB. \
         Below the cap it follows the system volume.",
        |k| k.usb_volume,
        "%",
        (0, 100),
        1,
        |ui, v| ui.edit("usb", "volume", &v.to_string()),
    );
    ui.nav.set_screen_bands(0, b.take(), 1);
    let mut col = column().child(top);
    if let Some(a) = accent {
        col = col.child(a);
    }
    col.child(mouse)
        .child(haptics)
        .child(gain)
        .child(headset)
        .child(usb)
}

// ------------------------------------------------------------ Audio
const ROUTES: [&str; 3] = ["Auto", "Jack", "Speaker"];
const ROUTE_VALUES: [&str; 3] = ["auto", "jack", "speaker"];
const CURVES: [&str; 2] = ["Perceptual", "Linear"];
const CURVE_VALUES: [&str; 2] = ["perceptual", "linear"];

fn route_at(value: &str) -> usize {
    ROUTE_VALUES.iter().position(|v| *v == value).unwrap_or(0)
}

fn curve_at(value: &str) -> usize {
    CURVE_VALUES.iter().position(|v| *v == value).unwrap_or(0)
}

fn audio(ui: &Ui) -> View {
    let mut b = Bands::new(0);
    let route = {
        let k = ui.knobs.clone();
        move || {
            SharedString::from(match k.get().usb_route.as_str() {
                "jack" => "Jack".to_owned(),
                "speaker" => "Speaker".to_owned(),
                _ => "Auto".to_owned(),
            })
        }
    };
    let route_state = {
        let k = ui.knobs.clone();
        move || match k.get().usb_route.as_str() {
            "jack" | "speaker" => "ok",
            _ => "",
        }
    };
    let bt = {
        let k = ui.knobs.clone();
        move || SharedString::from(format!("{}%", k.get().bt_volume))
    };
    let usb = {
        let k = ui.knobs.clone();
        move || SharedString::from(format!("{}%", k.get().usb_volume))
    };
    let top = tiles(vec![
        tile("Headset route", route, route_state),
        tile("Headset volume", bt, || ""),
        tile("USB cap", usb, || ""),
    ]);
    let mut col = column().child(top);
    col = col.child(
        Cycle::new("Headset route")
            .help(
                "Where the pad plays over USB: by its jack, always its \
                         speaker, or decided by the jack. The daemon restarts for it.",
            )
            .choices(&ROUTES)
            .at({
                let k = ui.knobs.clone();
                move || route_at(&k.get().usb_route)
            })
            .pick({
                let ui = ui.clone();
                move |at: usize| ui.edit("usb", "route", &format!("'{}'", ROUTE_VALUES[at]))
            })
            .mount(&ui.nav, &mut b),
    );
    let band = b.band();
    col = col.child(count(
        ui,
        &mut b,
        band,
        "USB volume cap",
        "The most the pad's speaker and headset amp gives over \
                 USB. Below the cap it follows the system volume.",
        |k| k.usb_volume,
        "%",
        (0, 100),
        1,
        |ui, v| ui.edit("usb", "volume", &v.to_string()),
    ));
    col = col.child(
        Cycle::new("USB loudness curve")
            .help(
                "How the volume steps are spread: even to the ear, or a \
                         straight line. The daemon restarts for it.",
            )
            .choices(&CURVES)
            .at({
                let k = ui.knobs.clone();
                move || curve_at(&k.get().usb_curve)
            })
            .pick({
                let ui = ui.clone();
                move |at: usize| ui.edit("usb", "curve", &format!("'{}'", CURVE_VALUES[at]))
            })
            .mount(&ui.nav, &mut b),
    );
    let band = b.band();
    col = col.child(count(
        ui,
        &mut b,
        band,
        "Headset volume",
        "The pad's headset loudness, 0 to 100. The game's own \
                 volume control stacks on top.",
        |k| k.bt_volume,
        "%",
        (0, 100),
        1,
        |ui, v| ui.edit("bt", "volume", &v.to_string()),
    ));
    col = col.child(
        Toggle::new("Haptics")
            .help(
                "The pad's rumble while a game runs. It starts when the \
                         audio link to the pad is made again.",
            )
            .at({
                let k = ui.knobs.clone();
                move || k.get().bt_haptics
            })
            .flip({
                let ui = ui.clone();
                let k = ui.knobs.clone();
                move || {
                    ui.edit(
                        "bt",
                        "haptics",
                        if k.get().bt_haptics { "false" } else { "true" },
                    )
                }
            })
            .mount(&ui.nav, &mut b),
    );
    col = col.child(
        Toggle::new("Pad audio over Bluetooth")
            .help(
                "The pad's own speaker and headset over its Bluetooth \
                     link. The daemon restarts for it.",
            )
            .at({
                let k = ui.knobs.clone();
                move || k.get().bt_audio
            })
            .flip({
                let ui = ui.clone();
                let k = ui.knobs.clone();
                move || {
                    ui.edit(
                        "bt",
                        "audio",
                        if k.get().bt_audio { "false" } else { "true" },
                    )
                }
            })
            .mount(&ui.nav, &mut b),
    );
    col = col.child(
        Toggle::new("Send PC audio to the pad")
            .help(
                "What the PC plays leaves by the pad too. The daemon \
                     restarts for it.",
            )
            .at({
                let k = ui.knobs.clone();
                move || k.get().bt_forward
            })
            .flip({
                let ui = ui.clone();
                let k = ui.knobs.clone();
                move || {
                    ui.edit(
                        "bt",
                        "forward",
                        if k.get().bt_forward { "false" } else { "true" },
                    )
                }
            })
            .mount(&ui.nav, &mut b),
    );
    col = col.child(
        Toggle::new("No microphone")
            .help("The pad's headset mic stays off. The daemon restarts for it.")
            .at({
                let k = ui.knobs.clone();
                move || k.get().bt_no_mic
            })
            .flip({
                let ui = ui.clone();
                let k = ui.knobs.clone();
                move || {
                    ui.edit(
                        "bt",
                        "no_mic",
                        if k.get().bt_no_mic { "false" } else { "true" },
                    )
                }
            })
            .mount(&ui.nav, &mut b),
    );
    col = col.child(banner(
        "Bitrate, buffers and the forward device are written in the \
             config file (Options, Open the config file).",
        false,
    ));
    ui.nav.set_screen_bands(0, b.take(), 1);
    col
}

// ------------------------------------------------------------ Chords
/// The strip's button names as they are written on the pad.
const BUTTON_LABELS: [&str; 13] = [
    "Cross", "Circle", "Square", "Triangle", "L1", "R1", "L2", "R2", "L3", "R3", "Share",
    "Options", "Touchpad",
];

fn chords(ui: &Ui) -> View {
    let mut b = Bands::new(0);
    let bound = ui.chords.clone();
    let mut col = column();
    let band = b.band();
    col = col.child(count(
        ui,
        &mut b,
        band,
        "Trigger threshold",
        "How far L2 or R2 must be pulled to count as held for a \
         chord, in percent.",
        |k| k.threshold as u64,
        "%",
        (1, 100),
        1,
        |ui, v| {
            let msg = crate::threshold_set_and_reload(&v.to_string(), &ui.cmds);
            ui.report(msg);
            ui.refresh_knobs();
        },
    ));
    for (i, &button) in CHORD_BUTTONS.iter().enumerate() {
        let what = bound
            .get()
            .iter()
            .find(|(b, _)| b == button)
            .map(|(_, a)| a.clone())
            .unwrap_or_default();
        let sub = if what.is_empty() {
            SharedString::from("Not bound · Select to add")
        } else {
            SharedString::from(pretty_action(&what))
        };
        let text: SharedString = format!("PS + {}", BUTTON_LABELS[i]).into();
        let help = format!("What PS + {} does in a game.", BUTTON_LABELS[i]);
        col = col.child(
            Item::new(text)
                .sub(move || sub.clone())
                .help(help)
                .height(40.0)
                .trailing(vec![chevron(false).into_element()])
                .open({
                    let ui = ui.clone();
                    move || sheets::pick_action(&ui, button)
                })
                .mount(&ui.nav, &mut b),
        );
    }
    ui.nav.set_screen_bands(0, b.take(), 1);
    col
}

/// A chord's action as a person reads it: a built-in by what it does, a
/// keys combo by its keys, a shell command by its command.
fn pretty_action(spec: &str) -> String {
    let (base, repeat) = match spec.split_once('@') {
        Some((b, r))
            if r.split_once('/')
                .is_some_and(|(d, e)| d.parse::<u32>().is_ok() && e.parse::<u32>().is_ok()) =>
        {
            (b, true)
        }
        _ => (spec, false),
    };
    let mut text = if let Some(cmd) = base.strip_prefix("shell:") {
        format!("Run: {cmd}")
    } else if let Some(keys) = base.strip_prefix("keys:") {
        let parts: Vec<String> = keys.split('+').map(key_name).collect();
        format!("Keys: {}", parts.join(" + "))
    } else {
        match base {
            "mdrv:dashboard" | "mdrv:toggle-gui" => "Show or hide this window",
            "mdrv:shot" | "mdrv:screenshot" | "mdrv:capture" => "Take a screenshot",
            "mdrv:snip" => "Screenshot of a region",
            "mdrv:shot-full" | "mdrv:printscreen" => "Screenshot of the whole screen",
            "mdrv:clip-save" | "mdrv:clip" => "Save the last clip",
            "mdrv:rec" | "mdrv:record" => "Start or stop recording",
            "mdrv:gamebar" => "Open the Xbox Game Bar",
            "mdrv:mouse-toggle" | "mouse:toggle" => "Touchpad as a mouse",
            "mdrv:vol-up" => "System volume up",
            "mdrv:vol-down" => "System volume down",
            "mdrv:mute" => "Mute the system volume",
            "mdrv:play" | "mdrv:play-pause" => "Play or pause",
            "mdrv:next" => "Next track",
            "mdrv:prev" => "Previous track",
            "mdrv:desktop" => "Show the desktop",
            "mdrv:task-view" => "Task view",
            "mdrv:vd-left" => "The desktop to the left",
            "mdrv:vd-right" => "The desktop to the right",
            "mdrv:dantetl-overlay" | "mdrv:dtl-overlay" => "Dante overlay",
            "mdrv:dantetl-capture" | "mdrv:dtl-capture" => "Dante capture",
            "mdrv:launcher" => "Open the launcher",
            "mdrv:pin" | "mdrv:always-on-top" => "Keep the game window on top",
            other => other,
        }
        .to_owned()
    };
    if repeat {
        text.push_str(" (repeats while held)");
    }
    text
}

/// One key of a `keys:` combo as it is written on a keyboard.
fn key_name(key: &str) -> String {
    let k = key.trim();
    let mut chars = k.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return c.to_ascii_uppercase().to_string();
    }
    match k.to_ascii_lowercase().as_str() {
        "win" | "lwin" | "rwin" | "meta" => "Win".to_owned(),
        "ctrl" | "control" => "Ctrl".to_owned(),
        "shift" => "Shift".to_owned(),
        "alt" | "menu" => "Alt".to_owned(),
        "enter" | "return" => "Enter".to_owned(),
        "esc" | "escape" => "Esc".to_owned(),
        "space" => "Space".to_owned(),
        "tab" => "Tab".to_owned(),
        "back" | "backspace" => "Backspace".to_owned(),
        "del" | "delete" => "Delete".to_owned(),
        "ins" | "insert" => "Insert".to_owned(),
        "home" => "Home".to_owned(),
        "end" => "End".to_owned(),
        "pgup" => "PgUp".to_owned(),
        "pgdn" | "pgdown" => "PgDn".to_owned(),
        "left" => "\u{2190}".to_owned(),
        "right" => "\u{2192}".to_owned(),
        "up" => "\u{2191}".to_owned(),
        "down" => "\u{2193}".to_owned(),
        "prtsc" | "printscreen" | "snapshot" => "PrtSc".to_owned(),
        "volup" => "Volume up".to_owned(),
        "voldown" => "Volume down".to_owned(),
        "mute" => "Mute".to_owned(),
        "play" | "playpause" => "Play".to_owned(),
        "next" => "Next".to_owned(),
        "prev" => "Prev".to_owned(),
        "stop" => "Stop".to_owned(),
        other => other.to_ascii_uppercase(),
    }
}

// ------------------------------------------------------------- Input
const PS_MODES: [&str; 2] = ["Pass", "Swallow"];

fn input(ui: &Ui) -> View {
    let mut b = Bands::new(0);
    let mut col = column();
    col = col.child(
        Cycle::new("Mouse mode")
            .help(
                "How the touchpad moves the pointer while mouse mode is on \
                     (PS + R3): following the finger, or mapped onto the desktop.",
            )
            .choices(&["Relative", "Absolute"])
            .at({
                let k = ui.knobs.clone();
                move || usize::from(k.get().touch_mode == "absolute")
            })
            .pick({
                let ui = ui.clone();
                move |at: usize| {
                    ui.edit(
                        "daemon",
                        "touch_mode",
                        if at == 1 { "'absolute'" } else { "'relative'" },
                    )
                }
            })
            .mount(&ui.nav, &mut b),
    );
    let band = b.band();
    col = col.child(amount(
        ui,
        &mut b,
        band,
        "Touch sensitivity",
        "How far the pointer follows the touchpad in relative mode.",
        |k| k.touch_sens,
        (0.5, 3.0),
        0.1,
        |ui, v| ui.edit("daemon", "touch_sens", &v),
    ));
    let band = b.band();
    col = col.child(count(
        ui,
        &mut b,
        band,
        "Tap window",
        "How long a touch counts as a tap (a click), in milliseconds.",
        |k| k.tap_ms,
        " ms",
        (100, 400),
        10,
        |ui, v| ui.edit("daemon", "tap_ms", &v.to_string()),
    ));
    let band = b.band();
    col = col.child(count(
        ui,
        &mut b,
        band,
        "Long press",
        "How long a touch counts as a long press (a right click), in \
             milliseconds.",
        |k| k.long_ms,
        " ms",
        (300, 900),
        25,
        |ui, v| ui.edit("daemon", "long_ms", &v.to_string()),
    ));
    let band = b.band();
    col = col.child(count(
        ui,
        &mut b,
        band,
        "Pointer margin",
        "How far from a screen edge the pointer stops in absolute \
             mode, in pixels. The daemon restarts for it.",
        |k| k.margin,
        " px",
        (0, 80),
        2,
        |ui, v| ui.edit("daemon", "margin", &v.to_string()),
    ));
    col = col.child(
        Toggle::new("Keep the game in front")
            .help(
                "While a game window is pinned (mdrv:pin), other windows do \
                     not steal the focus from it.",
            )
            .at({
                let k = ui.knobs.clone();
                move || k.get().focus_guard
            })
            .flip({
                let ui = ui.clone();
                let k = ui.knobs.clone();
                move || {
                    ui.edit(
                        "daemon",
                        "focus_guard",
                        if k.get().focus_guard { "false" } else { "true" },
                    )
                }
            })
            .mount(&ui.nav, &mut b),
    );
    col = col.child(
        Cycle::new("PS button")
            .help(
                "The PS button alone reaches Windows (pass), or only the \
                     chords (swallow). It applies the next time a game loads the shim.",
            )
            .choices(&PS_MODES)
            .at({
                let k = ui.knobs.clone();
                move || usize::from(k.get().ps_mode == "swallow")
            })
            .pick({
                let ui = ui.clone();
                move |at: usize| {
                    let mode = PS_MODES[at].to_lowercase();
                    ui.edit("ps", "mode", &format!("'{mode}'"))
                }
            })
            .mount(&ui.nav, &mut b),
    );
    ui.nav.set_screen_bands(0, b.take(), 1);
    col.child(banner(
        "Stick dead zones and calibration are written in the config \
             file (Options, Open the config file).",
        false,
    ))
}

// -------------------------------------------------------------- Pads
/// The lightbar swatches: (label, config value, swatch color). The last
/// one opens the hex entry sheet instead of writing directly.
const SWATCHES: [(&str, &str, u32); 8] = [
    ("Auto", "", 0x707078),
    ("Blue", "blue", 0x0000FF),
    ("Red", "red", 0xFF0000),
    ("Green", "green", 0x00FF00),
    ("Pink", "pink", 0x800080),
    ("White", "white", 0xFFFFFF),
    ("Off", "off", 0x303036),
    ("Custom", "#", 0x9AA0A6),
];

/// The dot on a pad card: its resolved lightbar color (auto follows the
/// player slot, off is dark grey).
const TAG_NEUTRAL: AdaptiveColor = AdaptiveColor::rgb(0x52525b, 0xa1a1aa);

/// A small non-focusable status pill on a pad card.
fn tag(text: impl Into<SharedString>, tone: AdaptiveColor) -> View {
    let t: SharedString = text.into();
    view()
        .flex_none()
        .h(px(20.0))
        .px(px(7.0))
        .flex_row()
        .items_center()
        .rounded(px(6.0))
        .border_1()
        .border_color(tone.opacity(0.5))
        .bg(tone.opacity(0.14))
        .child(label(t, 10.0, false))
}

/// A small muted section heading (not part of the focus ring).
fn section_label(text: &'static str) -> View {
    view()
        .flex_none()
        .h(px(18.0))
        .px(px(2.0))
        .flex_row()
        .items_center()
        .child(label(text, 11.0, true))
}

/// The On/Off pill of a toggle row whose state arrives over the wire.
/// Unlike `tag` it reads its state live: a status change alone does not
/// build the screen again, so a pill fixed at build time would freeze.
fn state_tag(on: impl Fn() -> bool + Clone + 'static) -> View {
    let tone = {
        let on = on.clone();
        move || {
            if on() { OK } else { TAG_NEUTRAL }
        }
    };
    view()
        .flex_none()
        .h(px(20.0))
        .px(px(7.0))
        .flex_row()
        .items_center()
        .rounded(px(6.0))
        .border_1()
        .border_color({
            let tone = tone.clone();
            move || tone().opacity(0.5)
        })
        .bg(move || tone().opacity(0.14))
        .child(label(
            move || {
                if on() {
                    SharedString::from("On")
                } else {
                    SharedString::from("Off")
                }
            },
            10.0,
            false,
        ))
}

fn pad_color_title(pad: &PadSnapshot) -> String {
    let raw = pad.color.trim();
    if raw.is_empty() {
        "Auto".to_owned()
    } else if raw.starts_with('#') {
        raw.to_ascii_uppercase()
    } else {
        let mut c = raw.chars();
        match c.next() {
            Some(first) => first.to_uppercase().collect::<String>() + c.as_str(),
            None => "Auto".to_owned(),
        }
    }
}

fn pad_color_rgb(pad: &PadSnapshot) -> u32 {
    let raw = pad.color.trim();
    if let Some(h) = raw.strip_prefix('#') {
        if let Ok(v) = u32::from_str_radix(h, 16) {
            return v & 0xFF_FFFF;
        }
    }
    match raw {
        "blue" => 0x0000FF,
        "red" => 0xFF0000,
        "green" => 0x00FF00,
        "pink" => 0x800080,
        "white" => 0xFFFFFF,
        "off" => 0x303036,
        _ => {
            if pad.p1 {
                0x0000FF
            } else {
                0x707078
            }
        }
    }
}

/// Sends a pad command to the daemon (`docs/pads-panel-plan.md`).
fn pad_cmd(ui: &Ui, verb: &'static str, pad: &str, value: &str) {
    ui.cmds.lock().unwrap().push_back(Cmd::Pad {
        verb,
        pad: pad.to_owned(),
        value: value.to_owned(),
    });
}

/// What the pad's snapshot says of it now (its light, its name).
fn pad_field(ui: &Ui, id: &str, read: fn(&PadSnapshot) -> &str) -> String {
    ui.status
        .get()
        .pads
        .iter()
        .find(|p| p.identity == id)
        .map(read)
        .unwrap_or_default()
        .to_owned()
}

/// This pad's configured brightness (2 when absent or unreported).
fn pad_brightness(ui: &Ui, id: &str) -> i64 {
    ui.status
        .get()
        .pads
        .iter()
        .find(|p| p.identity == id)
        .and_then(|p| p.brightness)
        .unwrap_or(2) as i64
}

/// This pad's player-LED pattern (-1 = auto, as on the wire).
fn pad_pattern(ui: &Ui, id: &str) -> i64 {
    ui.status
        .get()
        .pads
        .iter()
        .find(|p| p.identity == id)
        .and_then(|p| p.pattern)
        .map(i64::from)
        .unwrap_or(-1)
}

fn pad_line(pad: &PadSnapshot) -> String {
    let mut line = transport_title(&pad.transport).to_owned();
    let battery = crate::pad_battery_label(pad);
    if !battery.is_empty() {
        if !line.is_empty() {
            line.push_str("  ");
        }
        line.push_str(&battery);
    }
    if !line.is_empty() {
        line.push_str("  ");
    }
    line.push_str(&pad.identity);
    line
}

/// The list of pads, or the detail of one (its `identity`).
fn pads(ui: &Ui, detail: Option<&str>) -> View {
    let mut b = Bands::new(0);
    let Some(id) = detail else {
        let pads = ui.pads();
        let ignored = ui.status.get().ignored_pads;
        if pads.is_empty() && ignored.is_empty() {
            ui.nav.set_screen_bands(0, b.take(), 1);
            return column().child(banner(
                "No pad is connected. Press PS on a pad to wake it.",
                false,
            ));
        }
        let shown = pads.len().min(4);
        let mut col = column();
        for pad in &pads[..shown] {
            let name = if pad.name.is_empty() {
                model_title(&pad.model).to_owned()
            } else {
                pad.name.clone()
            };
            let title: SharedString = if pad.p1 {
                format!("P1   {name}").into()
            } else {
                name.into()
            };
            let sub: SharedString = pad_line(pad).into();
            let share = pad.battery.unwrap_or(0) as f32 / 100.0;
            let state = charge(pad.battery.unwrap_or(0));
            let dot = pad_color_rgb(pad);
            let mut trailing: Vec<AnyElement> = Vec::new();
            match pad.transport.as_str() {
                "bt" => trailing.push(tag("BT", TAG_NEUTRAL).into_element()),
                "usb" => trailing.push(tag("USB", TAG_NEUTRAL).into_element()),
                _ => {}
            }
            match pad.charging.as_deref() {
                Some("charging") => trailing.push(tag("Charging", OK).into_element()),
                Some("full") => trailing.push(tag("Full", OK).into_element()),
                Some("not-charging") => trailing.push(tag("Not charging", WARN).into_element()),
                _ => {}
            }
            if pad.identifying {
                trailing.push(tag("Blinking", OK).into_element());
            }
            trailing.push(
                view()
                    .flex_none()
                    .w(px(12.0))
                    .h(px(12.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(themed(|t| t.border))
                    .bg(AdaptiveColor::rgb(dot, dot))
                    .into_element(),
            );
            trailing.push(meter(move || share, move || state).into_element());
            col = col.child(
                Item::new(title)
                    .sub(move || sub.clone())
                    .help("This pad: player 1, its light, its name, its link.")
                    .height(56.0)
                    .trailing(trailing)
                    .open({
                        let ui = ui.clone();
                        let id = pad.identity.clone();
                        move || ui.nav.open_detail(id.clone())
                    })
                    .mount(&ui.nav, &mut b),
            );
        }
        // Ignored (soft-disconnected USB) pads: a separate section below
        // the connected cards; selecting one enables it again.
        let ignored_shown = ignored.len().min(4usize.saturating_sub(shown));
        if ignored_shown > 0 {
            col = col.child(section_label("Ignored pads"));
        }
        for id in ignored.iter().take(ignored_shown) {
            col = col.child(
                Item::new("Ignored pad")
                    .sub({
                        let id = id.clone();
                        move || SharedString::from(id.clone())
                    })
                    .help("This pad was disconnected in software. Enable it to use it again.")
                    .height(48.0)
                    .trailing(vec![tag("Ignored", WARN).into_element()])
                    .open({
                        let ui = ui.clone();
                        let id = id.clone();
                        move || pad_cmd(&ui, "enable", &id, "")
                    })
                    .mount(&ui.nav, &mut b),
            );
        }
        ui.nav.set_screen_bands(0, b.take(), 1);
        let extra = pads.len().saturating_sub(shown) + ignored.len().saturating_sub(ignored_shown);
        if extra > 0 {
            col = col.child(banner(
                format!("{extra} more pad(s) are connected or ignored."),
                false,
            ));
        }
        if !pads.is_empty() || !ignored.is_empty() {
            let hint = if ignored.is_empty() {
                "Select a pad to rename it, change its light, test rumble or disconnect it."
            } else if pads.is_empty() {
                "Select an ignored pad to enable it again."
            } else {
                "Select a pad to manage it, or an ignored pad to enable it again."
            };
            col = col.child(banner(hint, false));
        }
        return col;
    };
    let Some(pad) = ui.pads().into_iter().find(|p| p.identity == id) else {
        ui.nav.set_screen_bands(0, b.take(), 1);
        return column().child(banner("That pad is gone. Go back to the list.", true));
    };
    let title = if pad.name.is_empty() {
        model_title(&pad.model).to_owned()
    } else {
        pad.name.clone()
    };
    let who: SharedString = if pad.p1 {
        format!("{title}  P1").into()
    } else {
        title.into()
    };
    let mut col = column().child(banner(format!("{}  {}", who, pad_line(&pad)), false));
    if pad.identifying {
        col = col.child(banner(
            "Blinking the light so you can find this pad…",
            false,
        ));
    }
    // The daemon answers per-pad commands from the build that says so
    // (`caps`); before it, the rows say what they will do.
    let live = ui.pad_cmds.get();
    let band = b.band();
    if pad.p1 {
        col = col.child(
            Unavailable::new("Player 1")
                .sub(|| SharedString::from("This pad is player 1."))
                .help("This pad is player 1: it drives the pointer and lists first.")
                .verb("P1")
                .band(band)
                .mount(&ui.nav, &mut b),
        );
    } else {
        col = col.child(
            Action::new("Player 1")
                .sub(|| SharedString::from("It drives the pointer and lists first."))
                .help("Makes this pad player 1, without reconnecting it.")
                .verb("Make P1")
                .run({
                    let ui = ui.clone();
                    let id = id.to_owned();
                    move || ui.edit("pads", "p1", &format!("'{id}'"))
                })
                .band(band)
                .mount(&ui.nav, &mut b),
        );
    }
    let band = b.band();
    col = col.child(if live {
        Action::new("Identify")
            .sub(|| SharedString::from("Blinks this pad's light."))
            .help("Shows which pad this is: its light blinks.")
            .verb("Blink")
            .run({
                let ui = ui.clone();
                let id = id.to_owned();
                move || pad_cmd(&ui, "identify", &id, "")
            })
            .band(band)
            .mount(&ui.nav, &mut b)
    } else {
        waiting(
            ui,
            &mut b,
            band,
            "Identify",
            "Blinks this pad's light",
            "Shows which pad this is: its light blinks.",
            "Blink",
        )
    });
    // Lightbar swatches: Cross writes the color at once (Auto follows the
    // player number; Custom opens the hex entry sheet).
    let band = b.band();
    if live {
        let mut strip = view().flex_row().items_center().gap(px(6.0));
        for (label, value, rgb) in SWATCHES {
            let id = id.to_owned();
            let selected = {
                let ui = ui.clone();
                let id = id.clone();
                move || {
                    let color = pad_field(&ui, &id, |p| &p.color);
                    if value == "#" {
                        color.starts_with('#')
                    } else {
                        color == value
                    }
                }
            };
            let help = if value == "#" {
                format!("Custom lightbar color: type a hex color for {label}.")
            } else if value == "" {
                "Lightbar color: Auto follows the player number.".to_owned()
            } else if value == "off" {
                "Lightbar color: Off leaves this pad's light dark.".to_owned()
            } else {
                format!("Lightbar color: {label}.")
            };
            let run = {
                let ui = ui.clone();
                let id = id.clone();
                move || {
                    if value == "#" {
                        let current = pad_field(&ui, &id, |p| &p.color);
                        let start = if current.starts_with('#') {
                            current
                        } else {
                            "#ff8800".to_owned()
                        };
                        let save: Arc<dyn Fn(&str) -> String> = {
                            let ui = ui.clone();
                            let id = id.clone();
                            Arc::new(move |typed| {
                                let mut s = typed.trim().to_ascii_lowercase();
                                if !s.starts_with('#') {
                                    s.insert(0, '#');
                                }
                                let ok =
                                    s.len() == 7 && s[1..].bytes().all(|c| c.is_ascii_hexdigit());
                                if !ok {
                                    return "Use #rrggbb, like #ff8800.".to_owned();
                                }
                                pad_cmd(&ui, "color", &id, &s);
                                String::new()
                            })
                        };
                        ui.nav.open_at(
                            crate::nav::SheetData::Value {
                                label: "Lightbar color (#rrggbb)".to_owned(),
                                value: start,
                                default: None,
                                save,
                            },
                            0,
                        );
                    } else {
                        pad_cmd(&ui, "color", &id, value);
                    }
                }
            };
            strip = strip.child(
                Swatch::new(label)
                    .color(rgb)
                    .selected(selected)
                    .help(help)
                    .run(run)
                    .band(band)
                    .mount(&ui.nav, &mut b),
            );
        }
        col = col.child(strip);
    } else {
        col = col.child(waiting(
            ui,
            &mut b,
            band,
            "Light",
            "This pad's lightbar color",
            "This pad's lightbar color. Auto follows the player number.",
            "Auto",
        ));
    }
    // LED brightness and the player-LED pattern (DualSense only): the
    // small lights next to the touchpad. Older daemons leave the values
    // off the wire, so the rows stay hidden until one answers.
    if live && pad.model == "dualsense" && pad.brightness.is_some() {
        col = col.child(
            NumberInput::new("LED brightness")
                .help("How bright this pad's small lights are: 0 dim, 2 bright.")
                .value({
                    let ui = ui.clone();
                    let id = id.to_owned();
                    move || SharedString::from(pad_brightness(&ui, &id).to_string())
                })
                .anchor({
                    let ui = ui.clone();
                    let id = id.to_owned();
                    move || pad_brightness(&ui, &id) as f64
                })
                .range(0.0, 2.0)
                .step(1.0)
                .format(move |at: f64| SharedString::from((at.round() as i64).to_string()))
                .on_change({
                    let ui = ui.clone();
                    let id = id.to_owned();
                    move |at: f64| {
                        let now = pad_brightness(&ui, &id);
                        let next = (at.round() as i64).clamp(0, 2);
                        if next != now {
                            pad_cmd(&ui, "brightness", &id, &next.to_string());
                        }
                    }
                })
                .click({
                    let ui = ui.clone();
                    let id = id.to_owned();
                    move || {
                        let now = pad_brightness(&ui, &id);
                        let ui_save = ui.clone();
                        let id_save = id.clone();
                        #[allow(clippy::arc_with_non_send_sync)]
                        let save: Arc<dyn Fn(&str) -> String> = Arc::new(move |typed| {
                            let typed = typed.trim();
                            if typed.is_empty() {
                                return "Type a number.".to_owned();
                            }
                            let Ok(next) = typed.parse::<u64>() else {
                                return format!("{typed} is not a number.");
                            };
                            let next = next.clamp(0, 2);
                            if next as i64 != pad_brightness(&ui_save, &id_save) {
                                pad_cmd(&ui_save, "brightness", &id_save, &next.to_string());
                            }
                            String::new()
                        });
                        ui.nav.open_at(
                            crate::nav::SheetData::Value {
                                label: "LED brightness".to_owned(),
                                value: now.to_string(),
                                default: Some("2".to_owned()),
                                save,
                            },
                            0,
                        );
                    }
                })
                .mount(&ui.nav, &mut b),
        );
    }
    if live && pad.model == "dualsense" && pad.pattern.is_some() {
        col = col.child(
            NumberInput::new("Player LEDs")
                .help(
                    "The little lights under the touchpad: Auto follows the player number, 0 hides them, 1-7 pick a shape.",
                )
                .value({
                    let ui = ui.clone();
                    let id = id.to_owned();
                    move || {
                        let v = pad_pattern(&ui, &id);
                        SharedString::from(if v < 0 {
                            "Auto".to_owned()
                        } else {
                            v.to_string()
                        })
                    }
                })
                .anchor({
                    let ui = ui.clone();
                    let id = id.to_owned();
                    move || pad_pattern(&ui, &id) as f64
                })
                .range(-1.0, 7.0)
                .step(1.0)
                .format(move |at: f64| {
                    let v = at.round() as i64;
                    SharedString::from(if v < 0 {
                        "Auto".to_owned()
                    } else {
                        v.to_string()
                    })
                })
                .on_change({
                    let ui = ui.clone();
                    let id = id.to_owned();
                    move |at: f64| {
                        let now = pad_pattern(&ui, &id);
                        let next = (at.round() as i64).clamp(-1, 7);
                        if next != now {
                            let v = if next < 0 {
                                "auto".to_owned()
                            } else {
                                next.to_string()
                            };
                            pad_cmd(&ui, "pattern", &id, &v);
                        }
                    }
                })
                .click({
                    let ui = ui.clone();
                    let id = id.to_owned();
                    move || {
                        let now = pad_pattern(&ui, &id);
                        let ui_save = ui.clone();
                        let id_save = id.clone();
                        #[allow(clippy::arc_with_non_send_sync)]
                        let save: Arc<dyn Fn(&str) -> String> = Arc::new(move |typed| {
                            let typed = typed.trim();
                            if typed.eq_ignore_ascii_case("auto") {
                                if pad_pattern(&ui_save, &id_save) != -1 {
                                    pad_cmd(&ui_save, "pattern", &id_save, "auto");
                                }
                                return String::new();
                            }
                            if typed.is_empty() {
                                return "Type a number, or \"auto\".".to_owned();
                            }
                            let Ok(next) = typed.parse::<i64>() else {
                                return format!("{typed} is not a number.");
                            };
                            let next = next.clamp(-1, 7);
                            if next != pad_pattern(&ui_save, &id_save) {
                                let v = if next < 0 {
                                    "auto".to_owned()
                                } else {
                                    next.to_string()
                                };
                                pad_cmd(&ui_save, "pattern", &id_save, &v);
                            }
                            String::new()
                        });
                        let shown = if now < 0 {
                            "Auto".to_owned()
                        } else {
                            now.to_string()
                        };
                        ui.nav.open_at(
                            crate::nav::SheetData::Value {
                                label: "Player LEDs".to_owned(),
                                value: shown,
                                default: Some("auto".to_owned()),
                                save,
                            },
                            0,
                        );
                    }
                })
                .mount(&ui.nav, &mut b),
        );
    }
    let band = b.band();
    col = col.child(if live {
        let current_name = pad_field(ui, id, |p| &p.name);
        let sub = if current_name.is_empty() {
            SharedString::from("No name: the model is shown.")
        } else {
            SharedString::from(current_name.clone())
        };
        Action::new("Name")
            .sub(move || sub.clone())
            .help(
                "What this pad is called here, for the one who holds it. Opens the keyboard entry.",
            )
            .verb("Rename")
            .run({
                let ui = ui.clone();
                let id = id.to_owned();
                move || {
                    let start = pad_field(&ui, &id, |p| &p.name);
                    let save: Arc<dyn Fn(&str) -> String> = {
                        let ui = ui.clone();
                        let id = id.clone();
                        Arc::new(move |typed| {
                            let name = typed.trim();
                            if name.chars().count() > 24 {
                                return "Keep the name to 24 characters.".to_owned();
                            }
                            if name.contains('"') || name.contains('\\') {
                                return "Leave out quotes and backslashes.".to_owned();
                            }
                            pad_cmd(&ui, "name", &id, name);
                            String::new()
                        })
                    };
                    ui.nav.open_at(
                        crate::nav::SheetData::Value {
                            label: "Pad name".to_owned(),
                            value: start,
                            default: None,
                            save,
                        },
                        0,
                    );
                }
            })
            .band(band)
            .mount(&ui.nav, &mut b)
    } else {
        waiting(
            ui,
            &mut b,
            band,
            "Name",
            "What this pad is called here",
            "What this pad is called here, for the one who holds it.",
            "None",
        )
    });
    let band = b.band();
    col = col.child(if live {
        Action::new("Test rumble")
            .sub(|| SharedString::from("A short rumble on this pad."))
            .help("Checks that this pad shakes.")
            .verb("Rumble")
            .run({
                let ui = ui.clone();
                let id = id.to_owned();
                move || pad_cmd(&ui, "rumble", &id, "")
            })
            .band(band)
            .mount(&ui.nav, &mut b)
    } else {
        waiting(
            ui,
            &mut b,
            band,
            "Test rumble",
            "A short rumble on this pad",
            "Checks that this pad shakes.",
            "Rumble",
        )
    });
    // In-place two-step disconnect: the first press arms the chip for
    // five seconds, a second press runs it, and Cancel disarms at once.
    let armed = ui.disarm_pad.get() == id;
    let band = b.band();
    if live && armed {
        col = col.child(
            Action::new("Disconnect")
                .sub(|| SharedString::from("Press Select again to confirm. Reverts in 5 seconds."))
                .help(
                    "Bluetooth: the pad turns off (PS wakes it). USB: the daemon ignores \
                     the pad until it is enabled again.",
                )
                .verb("Confirm")
                .run({
                    let ui = ui.clone();
                    let id = id.to_owned();
                    move || {
                        pad_cmd(&ui, "disconnect", &id, "");
                        ui.disarm_disconnect();
                        ui.nav.close();
                    }
                })
                .band(band)
                .mount(&ui.nav, &mut b),
        );
        let band = b.band();
        col = col.child(
            Action::new("Cancel")
                .sub(|| SharedString::from("Keep this pad connected."))
                .help("Leaves the pad as it is.")
                .verb("Keep")
                .run({
                    let ui = ui.clone();
                    move || ui.disarm_disconnect()
                })
                .band(band)
                .mount(&ui.nav, &mut b),
        );
    } else {
        col = col.child(if live {
            Action::new("Disconnect")
                .sub(|| {
                    SharedString::from("Bluetooth: the pad turns off. USB: ignored until enabled.")
                })
                .help(
                    "Bluetooth: the pad turns off (PS wakes it). USB: the daemon ignores \
                     the pad until it is enabled again. Press Select again to confirm.",
                )
                .verb("Disconnect")
                .run({
                    let ui = ui.clone();
                    let id = id.to_owned();
                    move || ui.arm_disconnect(&id)
                })
                .band(band)
                .mount(&ui.nav, &mut b)
        } else {
            waiting(
                ui,
                &mut b,
                band,
                "Disconnect",
                "Bluetooth: the pad turns off. USB: ignored until enabled.",
                "Bluetooth: the pad turns off (PS wakes it). USB: the daemon \
                 ignores the pad until it is enabled again.",
                "Disconnect",
            )
        });
    }
    ui.nav.set_screen_bands(0, b.take(), 1);
    col
}

/// A row for what the daemon does not answer yet: `what` says what it
/// will do, and that it waits for the daemon's update.
#[allow(clippy::too_many_arguments)]
fn waiting(
    ui: &Ui,
    b: &mut Bands,
    band: usize,
    text: &'static str,
    what: &'static str,
    help: &str,
    verb: &'static str,
) -> View {
    Unavailable::new(text)
        .sub(move || SharedString::from(format!("{what}. Waits for a daemon update.")))
        .help(help)
        .verb(verb)
        .band(band)
        .mount(&ui.nav, b)
}

// ------------------------------------------------------------ System
const THEMES: [&str; 3] = ["System", "Light", "Dark"];
const TOAST_POSITIONS: [&str; 6] = [
    "Top left",
    "Top center",
    "Top right",
    "Bottom left",
    "Bottom center",
    "Bottom right",
];
const TOAST_POSITION_VALUES: [&str; 6] = [
    "top-left",
    "top-center",
    "top-right",
    "bottom-left",
    "bottom-center",
    "bottom-right",
];

fn system(ui: &Ui) -> View {
    let mut b = Bands::new(0);
    let col = column()
        .children(main_rows(ui, &mut b))
        .children(log_rows(ui, &mut b))
        .children(toast_rows(ui, &mut b))
        .children(notices_rows(ui, &mut b));
    ui.nav.set_screen_bands(0, b.take(), 1);
    col
}

/// The system page's own rows: the daemon, the config file, the theme.
fn main_rows(ui: &Ui, b: &mut Bands) -> Vec<View> {
    let mut rows = Vec::new();
    rows.push(
        Action::new("Daemon")
            .sub({
                let c = ui.connected.clone();
                move || {
                    if c.get() {
                        SharedString::from("Running. Restart it for the knobs that need it.")
                    } else {
                        SharedString::from("Not running. Restart starts it.")
                    }
                }
            })
            .help(
                "Stops the daemon and starts it again. The pads reconnect by \
                 themselves.",
            )
            .verb("Restart")
            .run({
                let cell = ui.cell.clone();
                move || {
                    let cell = cell.clone();
                    std::thread::spawn(move || {
                        let msg = match restart_daemon() {
                            Ok(()) => "daemon: restarted (reconnecting...)".to_owned(),
                            Err(e) => format!("daemon: restart FAILED: {e}"),
                        };
                        crate::ui::post_note(&cell, msg);
                    });
                }
            })
            .mount(&ui.nav, b),
    );
    // Start at logon: the daemon's logon task, and this app's beside it.
    // The toggle asks the daemon; its reply and the fresh status that
    // follows update the row, so the pill and the second line read the
    // status signal live (a status change alone rebuilds nothing).
    let auto_on = {
        let s = ui.status;
        move || s.get().autostart
    };
    let auto_sub = {
        let s = ui.status;
        move || {
            let s = s.get();
            if !s.autostart {
                SharedString::from("not registered")
            } else if s.autostart_gui {
                SharedString::from("daemon + app")
            } else {
                SharedString::from("daemon only")
            }
        }
    };
    rows.push(
        Item::new("Start at logon")
            .sub(auto_sub)
            .help(
                "Register the daemon and this app at sign-in (Task Scheduler, no \
                 admin needed).",
            )
            .trailing(vec![state_tag(auto_on).into_element()])
            .open({
                let ui = ui.clone();
                move || {
                    let on = ui.status.get().autostart;
                    ui.cmds.lock().unwrap().push_back(Cmd::Autostart(!on));
                }
            })
            .mount(&ui.nav, b),
    );
    rows.push(
        Action::new("Config file")
            .sub(|| SharedString::from("config.toml, with a comment per knob."))
            .help("Opens config.toml in the app that edits it.")
            .verb("Open")
            .run(crate::open_config_file)
            .mount(&ui.nav, b),
    );
    rows.push(
        Action::new("Reload config")
            .sub({
                let msg = ui.reload_msg.clone();
                move || {
                    let m = msg.get();
                    if m.is_empty() {
                        SharedString::from("Reads config.toml as it is now.")
                    } else {
                        m.into()
                    }
                }
            })
            .help("Makes the daemon read config.toml again.")
            .verb("Reload")
            .run({
                let ui = ui.clone();
                move || ui.cmds.lock().unwrap().push_back(Cmd::Reload)
            })
            .mount(&ui.nav, b),
    );
    rows.push(
        Action::new("Restore backup")
            .sub(|| SharedString::from("config.toml.bak: the file before its last edit."))
            .help("Puts config.toml.bak back as config.toml.")
            .verb("Restore")
            .run({
                let ui = ui.clone();
                move || {
                    let msg = crate::restore_config_backup(&ui.cmds);
                    ui.report(msg);
                    ui.refresh_knobs();
                    ui.refresh_chords();
                }
            })
            .mount(&ui.nav, b),
    );
    rows.push(
        Cycle::new("Theme")
            .help("The dashboard's colors.")
            .choices(&THEMES)
            .at({
                let t = ui.theme_mode.clone();
                move || t.get() as usize
            })
            .pick({
                let ui = ui.clone();
                move |at: usize| {
                    let mode = at as u8;
                    ui.theme_mode.set(mode);
                    set_color_scheme(match mode {
                        1 => Appearance::Light,
                        2 => Appearance::Dark,
                        _ => Appearance::System,
                    });
                }
            })
            .mount(&ui.nav, b),
    );
    rows.push(
        Toggle::new("Circle to confirm")
            .help(
                "PlayStation style: ○ selects and ✕ goes back. Off: ✕ selects and ○ goes back. \
                 The keyboard never swaps: Enter confirms, Esc goes back.",
            )
            .at({
                let k = ui.knobs.clone();
                move || k.get().circle_confirm
            })
            .flip({
                let ui = ui.clone();
                let k = ui.knobs.clone();
                move || {
                    ui.edit(
                        "gui",
                        "circle_confirm",
                        if k.get().circle_confirm {
                            "false"
                        } else {
                            "true"
                        },
                    );
                }
            })
            .mount(&ui.nav, b),
    );
    let reloaded = {
        let ui = ui.clone();
        move || !ui.reload_msg.get().is_empty()
    };
    let reloaded_line = {
        let ui = ui.clone();
        move || banner(move || ui.reload_msg.get(), false)
    };
    rows.push(view().child(when(reloaded, reloaded_line)));
    rows
}

/// The log of the daemon, as it comes.
fn log_rows(ui: &Ui, b: &mut Bands) -> Vec<View> {
    let paused = signal(false);
    let frozen = signal(String::new());
    let logtail = ui.logtail.clone();
    let shown = {
        let paused = paused.clone();
        let frozen = frozen.clone();
        let logtail = logtail.clone();
        move || {
            let all = if paused.get() {
                frozen.get()
            } else {
                logtail.get()
            };
            SharedString::from(last_lines(&all, 17))
        }
    };
    let band = b.band();
    let run: Arc<dyn Fn()> = {
        let paused = paused.clone();
        let frozen = frozen.clone();
        let logtail = logtail.clone();
        Arc::new(move || {
            let next = !paused.get();
            if next {
                frozen.set(logtail.get());
            }
            paused.set(next);
        })
    };
    let ctx = Ctx::new(
        &ui.nav,
        b,
        band,
        CellSpec::pressable(
            "Freezes the view. Copy and Save use the live log.".to_owned(),
            run,
        ),
    );
    let pause = ctx.shell(true, 36.0).flex_1().justify_center().child(label(
        {
            let paused = paused.clone();
            move || {
                if paused.get() {
                    SharedString::from("Resume")
                } else {
                    SharedString::from("Pause")
                }
            }
        },
        12.0,
        false,
    ));
    let run: Arc<dyn Fn()> = {
        let logtail = logtail.clone();
        Arc::new(move || {
            let _ = nsh_core::element::set_clipboard_text(logtail.get());
        })
    };
    let ctx = Ctx::new(
        &ui.nav,
        b,
        band,
        CellSpec::pressable("Copies the whole log.".to_owned(), run),
    );
    let copy = ctx
        .shell(true, 36.0)
        .flex_1()
        .justify_center()
        .child(label("Copy", 12.0, false));
    let run: Arc<dyn Fn()> = {
        let logtail = logtail.clone();
        let cell = ui.cell.clone();
        Arc::new(move || {
            let msg = match log_dump_path() {
                Some(p) => match std::fs::write(&p, logtail.get()) {
                    Ok(()) => format!("saved {}", p.display()),
                    Err(e) => format!("save failed: {e}"),
                },
                None => "save: LOCALAPPDATA unknown".to_owned(),
            };
            crate::ui::post_note(&cell, msg);
        })
    };
    let ctx = Ctx::new(
        &ui.nav,
        b,
        band,
        CellSpec::pressable("Writes the log to gui-log.txt.".to_owned(), run),
    );
    let save = ctx
        .shell(true, 36.0)
        .flex_1()
        .justify_center()
        .child(label("Save", 12.0, false));
    vec![
        view()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .overflow_hidden()
            .child(
                text(shown)
                    .text_size(px(11.0))
                    .line_height(px(15.0))
                    .text_color(themed(|t| t.muted_foreground)),
            ),
        view()
            .flex_row()
            .flex_shrink(0.0)
            .gap(px(8.0))
            .child(pause)
            .child(copy)
            .child(save),
    ]
}

/// The last `n` lines of a log.
fn last_lines(log: &str, n: usize) -> String {
    let lines: Vec<&str> = log.lines().collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].join("\n")
}

/// The screenshot toast, as the next PS + Share shows it.
fn toast_rows(ui: &Ui, b: &mut Bands) -> Vec<View> {
    let band = b.band();
    let opacity = count(
        ui,
        b,
        band,
        "Shot toast opacity",
        "How solid the screenshot toast is, 0 to 100 percent.",
        |k| k.toast_opacity as u64,
        "%",
        (0, 100),
        5,
        |ui, v| {
            let msg = toast_set_and_reload("toast_opacity", Some(&v.to_string()), &ui.cmds);
            ui.report(msg);
            ui.refresh_knobs();
        },
    );
    let position = Cycle::new("Shot toast position")
        .help("Which corner or side of the screen the screenshot toast shows at.")
        .choices(&TOAST_POSITIONS)
        .at({
            let k = ui.knobs.clone();
            move || {
                TOAST_POSITION_VALUES
                    .iter()
                    .position(|v| *v == k.get().toast_pos)
                    .unwrap_or(0)
            }
        })
        .pick({
            let ui = ui.clone();
            move |at: usize| {
                let msg =
                    toast_set_and_reload("toast_pos", Some(TOAST_POSITION_VALUES[at]), &ui.cmds);
                ui.report(msg);
                ui.refresh_knobs();
            }
        })
        .mount(&ui.nav, b);
    vec![
        opacity,
        position,
        banner(
            "The toast is the small window that confirms a screenshot \
             (PS + Share). It shows from the next shot.",
            false,
        ),
    ]
}

/// A `[notify]` toggle; `key` is its config key.
fn notify_toggle(
    ui: &Ui,
    b: &mut Bands,
    band: usize,
    text: &'static str,
    help: &str,
    key: &'static str,
    get: fn(&crate::ui::Knobs) -> bool,
) -> View {
    let k1 = ui.knobs.clone();
    let k2 = ui.knobs.clone();
    let ui_t = ui.clone();
    Toggle::new(text)
        .help(help)
        .at(move || get(&k1.get()))
        .flip(move || {
            let on = get(&k2.get());
            ui_t.edit("notify", key, if on { "false" } else { "true" });
        })
        .band(band)
        .mount(&ui.nav, b)
}

/// `[notify]` preferences: one switch per event, then the battery
/// threshold and how long a card holds. Position and opacity share the
/// shot toast's `[capture]` settings.
fn notices_rows(ui: &Ui, b: &mut Bands) -> Vec<View> {
    let mut rows = Vec::new();
    let items: [(
        &'static str,
        &'static str,
        &'static str,
        fn(&crate::ui::Knobs) -> bool,
    ); 7] = [
        (
            "Notices",
            "Master switch for every state-change popup. Off silences them all.",
            "enabled",
            |k| k.notify_enabled,
        ),
        (
            "Touchpad mouse",
            "Shows a notice when PS + R3 turns touchpad-as-mouse on or off.",
            "mouse",
            |k| k.notify_mouse,
        ),
        (
            "Always on top",
            "Shows a notice when the pin chord pins or unpins a window.",
            "pin",
            |k| k.notify_pin,
        ),
        (
            "Launcher",
            "Shows a notice when the launcher opens or fails to start.",
            "launcher",
            |k| k.notify_launcher,
        ),
        (
            "DanteTL",
            "Shows a notice when a DanteTL overlay/capture command is sent or unreachable.",
            "dante",
            |k| k.notify_dante,
        ),
        (
            "Pad connected",
            "Shows a notice when a pad connects or is re-enabled.",
            "pad_connect",
            |k| k.notify_pad_connect,
        ),
        (
            "Pad disconnected",
            "Shows a notice when a pad disconnects or is ignored.",
            "pad_disconnect",
            |k| k.notify_pad_disconnect,
        ),
    ];
    for (text, help, key, get) in items {
        let band = b.band();
        rows.push(notify_toggle(ui, b, band, text, help, key, get));
    }
    let band = b.band();
    let battery = notify_toggle(
        ui,
        b,
        band,
        "Pad battery low",
        "Shows one notice when a pad drops to the low-battery threshold while not charging.",
        "pad_battery",
        |k| k.notify_pad_battery,
    );
    let band = b.band();
    let threshold = count(
        ui,
        b,
        band,
        "Low battery at",
        "Battery percent that triggers the low-battery notice (1 to 100).",
        |k| k.notify_battery_low as u64,
        "%",
        (1, 100),
        5,
        |ui, v| ui.edit("notify", "battery_low", &v.to_string()),
    );
    let band = b.band();
    let hold = count(
        ui,
        b,
        band,
        "Notice hold",
        "How long a state-change notice stays fully visible before fading, in milliseconds.",
        |k| k.notify_hold_ms,
        " ms",
        (600, 10000),
        200,
        |ui, v| ui.edit("notify", "hold_ms", &v.to_string()),
    );
    rows.push(battery);
    rows.push(threshold);
    rows.push(hold);
    rows.push(banner(
        "Notices use the shot toast's corner and opacity (System, Toast). \
         The switches live in [notify] in the config file.",
        false,
    ));
    rows
}
