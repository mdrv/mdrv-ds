//! The chord legend: a second window the daemon asks for. The
//! `mdrv:legend` chord (hold PS, press the bound button) pushes a
//! `legend` event: the chords that are bound and how long the hold
//! lasts. This module owns the window that shows them — frameless and
//! topmost above every window (a game pinned always-on-top included),
//! never activating or taking the focus, so the game keeps the keyboard
//! while the card is up. A `legend-close` event, a press anywhere on
//! the card, or the GUI's own safety timer takes it down.

use nsh_core::desktop::{
    WindowAttributes, WindowFrame, WindowKind, WindowLevel, WindowPosition, Workspaces,
};
use nsh_core::element::desktop::{current_window, window};
use nsh_core::geometry::{Points, Size};
use nsh_core::prelude::*;

use crate::ui::Ui;
use crate::widgets::{colored, label, themed};

/// The legend's width: a pill plus a long line of what the chord does.
pub(crate) const LEGEND_W: f32 = 520.0;

/// The card's bands and gaps; the window's height is computed from
/// them (`legend_height`), so it hugs the rows it shows.
const LEGEND_PAD: f32 = 24.0;
const LEGEND_HEADER: f32 = 56.0;
const LEGEND_ROW: f32 = 36.0;
const LEGEND_FOOTER: f32 = 32.0;
const LEGEND_GAP: f32 = 16.0;

/// The tallest the legend opens: longer legends are cut at
/// [`legend_max_rows`] rows. A dashboard page scrolls when the window
/// is short (the wheel, the right stick, the ring's auto-reveal),
/// but the legend card keeps this fixed cap.
const LEGEND_MAX_H: f32 = 720.0;

/// The window's height for `rows` rows: the card's natural height,
/// capped at [`LEGEND_MAX_H`].
pub(crate) fn legend_height(rows: usize) -> f32 {
    (LEGEND_PAD * 2.0
        + LEGEND_HEADER
        + LEGEND_GAP
        + rows as f32 * LEGEND_ROW
        + LEGEND_GAP
        + LEGEND_FOOTER)
        .min(LEGEND_MAX_H)
}

/// The rows the capped window can show.
pub(crate) fn legend_max_rows() -> usize {
    ((LEGEND_MAX_H - (LEGEND_PAD * 2.0 + LEGEND_HEADER + LEGEND_GAP + LEGEND_GAP + LEGEND_FOOTER))
        / LEGEND_ROW) as usize
}

/// A description as one line: trimmed, and cut at `max` characters
/// with an ellipsis (the label has no text overflow of its own).
fn one_line(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let cut: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{cut}\u{2026}")
}

/// A `legend` event's payload as the card's rows and hold: pairs with
/// an empty side are dropped (nothing to show), descriptions are one
/// line, and the hold never goes under a second (the daemon's default
/// is the 10 s the config asked for).
pub(crate) fn legend_from_wire(
    rows: Option<Vec<Vec<String>>>,
    hold_ms: Option<u32>,
) -> (Vec<(String, String)>, u32) {
    let rows = rows
        .unwrap_or_default()
        .into_iter()
        .filter_map(|pair| {
            let button = pair.first()?.trim();
            let what = pair.get(1)?.trim();
            if button.is_empty() || what.is_empty() {
                return None;
            }
            Some((button.to_owned(), one_line(what, 44)))
        })
        .collect();
    (rows, hold_ms.unwrap_or(10_000).max(1_000))
}

/// The legend window's attributes, over the `Popup` defaults
/// (`WindowAttributes::for_kind`: frameless, no taskbar button, every
/// workspace, `Floating` above all of them). The pins below keep the
/// game in charge: the window never activates or takes the focus, and
/// only the app closes it (`legend-close`, a press on the card, the
/// safety timer) — not a blur, not Escape.
pub(crate) fn legend_attrs() -> WindowAttributes {
    // Field by field (the dashboard's pattern): the type is
    // `#[non_exhaustive]`, so a struct expression is refused.
    let mut attrs = WindowAttributes::default();
    attrs.title = Some("mdrv-ds chords".into());
    attrs.activate = Some(false);
    attrs.focusable = Some(false);
    attrs.close_on_blur = Some(false);
    attrs.close_on_escape = Some(false);
    attrs.level = Some(WindowLevel::Floating);
    attrs.workspaces = Some(Workspaces::All);
    attrs.taskbar = Some(false);
    attrs.resizable = Some(false);
    attrs.minimizable = Some(false);
    attrs.maximizable = Some(false);
    attrs.closable = Some(false);
    attrs.movable = Some(true);
    attrs.shadow = Some(true);
    attrs.transparent = Some(false);
    attrs
}

/// The legend window, beside the dashboard in the app's root. It opens
/// while `ui.legend_open` holds; its content builds again on every
/// open, so each show is a fresh card.
pub(crate) fn legend_window(ui: &Ui) -> impl IntoElement {
    window()
        .id("chord-legend")
        .kind(WindowKind::Popup)
        .default_position(WindowPosition::Center)
        .default_size(Size {
            width: Points(LEGEND_W),
            height: Points(legend_height(1)),
        })
        .title("mdrv-ds chords")
        .open(ui.legend_open)
        .attributes(legend_attrs())
        .on_open_change({
            let open = ui.legend_open;
            move |e| {
                if !e.open {
                    log::warn!("legend: closed by the platform ({:?})", e.reason);
                    open.set(false);
                }
            }
        })
        .content({
            let ui = ui.clone();
            move || {
                // Fit the window to this show's rows before it renders
                // (a height without a y keeps the top edge, so the card
                // grows downward from its centered top), then center it
                // again so a tall legend stays balanced on the screen.
                // The rows read also re-runs this when a second
                // `legend` event swaps the card while it is up.
                let rows = ui.legend_rows.get().len();
                let w = current_window();
                w.set_bounds(WindowFrame {
                    height: Some(Points(legend_height(rows))),
                    ..WindowFrame::default()
                });
                w.center(None);
                legend_card(ui.clone())
            }
        })
}

/// The card: header, one row per bound chord, footer. A press anywhere
/// on it closes the window.
pub(crate) fn legend_card(ui: Ui) -> impl IntoElement {
    let rows = ui.legend_rows.get();
    view()
        .w_full()
        .h_full()
        .flex_col()
        .p(px(LEGEND_PAD))
        .gap(px(LEGEND_GAP))
        .bg(crate::card_bg())
        .border_1()
        .border_color(themed(|t| t.border))
        .cursor(Cursor::Pointer)
        .focusable(false)
        .on_press({
            let open = ui.legend_open;
            move || open.set(false)
        })
        .child(legend_header())
        .child(legend_rows(rows))
        .child(legend_footer(&ui))
}

/// The title and how a chord is played.
fn legend_header() -> View {
    view()
        .flex_none()
        .h(px(LEGEND_HEADER))
        .flex_col()
        .justify_center()
        .gap(px(4.0))
        .child(label("PS chords", 15.0, false))
        .child(label("Hold PS + button", 12.0, true))
}

/// One band of rows, or the nothing-bound note.
fn legend_rows(rows: Vec<(SharedString, SharedString)>) -> View {
    let mut col = view().flex_1().min_h(px(0.0)).flex_col().gap(px(2.0));
    if rows.is_empty() {
        return col.child(
            view()
                .h(px(LEGEND_ROW))
                .flex_row()
                .items_center()
                .child(label(
                    "No chords bound \u{2014} add entries under [chords] in \
                     config.toml",
                    12.0,
                    true,
                )),
        );
    }
    for (button, what) in rows.into_iter().take(legend_max_rows()) {
        col = col.child(row(button, what));
    }
    col
}

/// A chord: the button in an accent pill, what it does beside it.
fn row(button: SharedString, what: SharedString) -> View {
    view()
        .flex_none()
        .h(px(LEGEND_ROW))
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(
            view()
                .flex_none()
                .min_w(px(56.0))
                .h(px(24.0))
                .px(px(10.0))
                .flex_row()
                .items_center()
                .justify_center()
                .rounded(px(7.0))
                .border_1()
                .border_color(themed(|t| t.primary.opacity(0.5)))
                .bg(themed(|t| t.primary.opacity(0.14)))
                .child(colored(button, 11.0, themed(|t| t.primary))),
        )
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .flex_row()
                .items_center()
                .child(label(what, 13.0, false)),
        )
}

/// The hold's countdown: the daemon closes the card when a button that
/// was not held goes down, or the hold runs out (the GUI's safety timer
/// adds 1.5 s for the road).
fn legend_footer(ui: &Ui) -> View {
    let hold = ui.legend_hold_ms;
    view()
        .flex_none()
        .h(px(LEGEND_FOOTER))
        .flex_row()
        .items_center()
        .border_t_1()
        .border_color(themed(|t| t.border))
        .child(label(
            move || {
                SharedString::from(format!(
                    "Press any button \u{b7} closes in {} s",
                    hold.get().div_ceil(1000)
                ))
            },
            12.0,
            true,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn height_grows_with_rows_and_stops_at_the_cap() {
        let (a, b, c) = (legend_height(0), legend_height(5), legend_height(20));
        assert!(a < b && b < c);
        assert_eq!(b, 168.0 + 5.0 * LEGEND_ROW);
        assert_eq!(c, LEGEND_MAX_H);
        assert!(legend_height(legend_max_rows()) < LEGEND_MAX_H);
        assert_eq!(legend_height(legend_max_rows() + 1), LEGEND_MAX_H);
    }

    #[test]
    fn one_line_trims_and_cuts_with_an_ellipsis() {
        assert_eq!(
            one_line("Toggle touchpad mouse", 44),
            "Toggle touchpad mouse"
        );
        assert_eq!(one_line("  padded  ", 44), "padded");
        let long = one_line(
            "Take a screenshot of the whole screen and save it to the pictures \
             folder",
            44,
        );
        assert_eq!(long.chars().count(), 44);
        assert!(long.ends_with('\u{2026}'));
        assert_eq!(one_line(&"x".repeat(44), 44), "x".repeat(44));
    }

    #[test]
    fn wire_events_parse_into_rows_and_hold() {
        let (rows, hold) = legend_from_wire(
            Some(vec![
                vec!["Cross".into(), "Screenshot".into()],
                vec!["  R1  ".into(), "  Toggle touchpad mouse  ".into()],
                vec!["L1".into(), String::new()],
                vec![String::new(), "Screenshot".into()],
                vec!["Triangle".into()],
            ]),
            None,
        );
        assert_eq!(hold, 10_000);
        assert_eq!(
            rows,
            vec![
                ("Cross".to_owned(), "Screenshot".to_owned()),
                ("R1".to_owned(), "Toggle touchpad mouse".to_owned()),
            ]
        );

        let (rows, hold) = legend_from_wire(None, Some(0));
        assert!(rows.is_empty());
        assert_eq!(hold, 1_000);

        let (rows, hold) = legend_from_wire(Some(Vec::new()), Some(12_345));
        assert!(rows.is_empty());
        assert_eq!(hold, 12_345);
    }

    #[test]
    fn the_legend_window_resolves_game_friendly_attributes() {
        let attrs = WindowAttributes::resolve(WindowKind::Popup, &legend_attrs());
        assert_eq!(attrs.activate, Some(false));
        assert_eq!(attrs.focusable, Some(false));
        assert_eq!(attrs.level, Some(WindowLevel::Floating));
        assert_eq!(attrs.close_on_blur, Some(false));
        assert_eq!(attrs.close_on_escape, Some(false));
        assert_eq!(attrs.taskbar, Some(false));
        assert_eq!(attrs.workspaces, Some(Workspaces::All));
    }
}
