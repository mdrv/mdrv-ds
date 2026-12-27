//! The controls of the screens. Each is one cell of a band: it shows the
//! focus ring when the navigation's path is on it, and its cell says what
//! Cross and the arrows do on it (the footer repeats that). Nothing here
//! is a stop of the engine's own focus (the dashboard keeps its own), and
//! no control sits inside another: a press reaches the one view that
//! listens.

use nsh_base::theme;
use nsh_core::prelude::*;

use crate::hover_bg;
use crate::nav::{Band, CellSpec, Path};
use crate::ui::Ui;

/// The states of a control, strongest first: the ring, the pointer, the
/// rest. A disabled control takes neither.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    Focus,
    Hover,
    Rest,
}

/// The bands of a screen or a panel of page `page` while it is built:
/// every control adds the cell it is to the band being made, left to
/// right, and the screen hands them to the navigation when it is done.
pub struct Bands {
    page: usize,
    bands: Vec<Band>,
}

impl Bands {
    pub fn new(page: usize) -> Self {
        Self {
            page,
            bands: Vec::new(),
        }
    }

    /// Starts a band: the controls made next are its cells.
    pub fn band(&mut self) -> usize {
        self.bands.push(Band { cells: Vec::new() });
        self.bands.len() - 1
    }

    /// Adds a cell to band `band` and says where it is.
    fn push(&mut self, band: usize, cell: CellSpec) -> (usize, usize) {
        let cells = &mut self.bands[band].cells;
        cells.push(cell);
        (band, cells.len() - 1)
    }

    pub fn take(&mut self) -> Vec<Band> {
        std::mem::take(&mut self.bands)
    }
}

/// A control's place and what it is for: the ring is on it or not, and a
/// press moves the ring there and runs it.
#[derive(Clone)]
pub struct Ctx {
    pub ui: Ui,
    pub path: Path,
    /// A cell of the open panel (not of the screen under it).
    pub in_sheet: bool,
}

impl Ctx {
    /// The next cell of `band`: `cell` says what Cross and the arrows do
    /// on it.
    pub fn new(ui: &Ui, bands: &mut Bands, band: usize, cell: CellSpec) -> Self {
        let (band, cell) = bands.push(band, cell);
        Self {
            ui: ui.clone(),
            path: Path {
                tab: ui.nav.tab().get(),
                page: bands.page,
                band,
                cell,
            },
            in_sheet: false,
        }
    }

    /// The same for a cell of the open panel.
    pub fn in_sheet(ui: &Ui, bands: &mut Bands, band: usize, cell: CellSpec) -> Self {
        let mut ctx = Self::new(ui, bands, band, cell);
        ctx.in_sheet = true;
        ctx
    }

    /// Whether the ring is on this cell.
    pub fn focused(&self) -> impl Fn() -> bool + Clone + 'static {
        let ui = self.ui.clone();
        let path = self.path;
        let in_sheet = self.in_sheet;
        move || {
            if in_sheet {
                ui.nav.focused_in_sheet(path.band, path.cell)
            } else {
                ui.nav.focused(path.page, path.band, path.cell)
            }
        }
    }

    fn look(&self, enabled: bool) -> impl Fn() -> Option<Look> + Clone + 'static {
        let focused = self.focused();
        let ui = self.ui.clone();
        let path = self.path;
        let in_sheet = self.in_sheet;
        move || {
            if !enabled {
                None
            } else if focused() {
                Some(Look::Focus)
            } else if ui.nav.hovered(path, in_sheet) {
                Some(Look::Hover)
            } else {
                Some(Look::Rest)
            }
        }
    }

    /// A press: the ring comes here, then what Cross does on it.
    fn press(&self) -> impl Fn() + Clone + 'static {
        let ui = self.ui.clone();
        let path = self.path;
        move || {
            ui.nav.focus_on(path);
            ui.nav.confirm();
        }
    }

    /// The row of a control: the ground of its state (the ring's fill and
    /// edge, the accent bar on its left, the pointer's) and the press.
    /// Disabled it is shown at 40 % and takes nothing.
    pub fn shell(&self, enabled: bool, height: f32) -> View {
        let look = self.look(enabled);
        let border = {
            let look = look.clone();
            move || match look() {
                Some(Look::Focus) => theme().ring,
                _ => crate::card_border(),
            }
        };
        let accent = {
            let look = look.clone();
            move || match look() {
                Some(Look::Focus) => theme().primary,
                _ => AdaptiveColor::TRANSPARENT,
            }
        };
        let enter = {
            let ui = self.ui.clone();
            let path = self.path;
            let in_sheet = self.in_sheet;
            move || ui.nav.hover(path, in_sheet)
        };
        let leave = {
            let ui = self.ui.clone();
            let path = self.path;
            move || ui.nav.unhover(path)
        };
        view()
            .flex_row()
            .items_center()
            .w_full()
            .h(px(height))
            .flex_shrink(0.0)
            .pl(px(8.0))
            .pr(px(12.0))
            .gap(px(10.0))
            .rounded(px(8.0))
            .border_1()
            .bg(move || match look() {
                Some(Look::Focus) => focus_bg(),
                Some(Look::Hover) => crate::hover_bg(),
                Some(Look::Rest) => crate::card_bg(),
                None => AdaptiveColor::TRANSPARENT,
            })
            .border_color(border)
            .opacity(move || if enabled { 1.0_f32 } else { 0.4_f32 })
            .transition_colors()
            .cursor(if enabled {
                Cursor::Pointer
            } else {
                Cursor::Default
            })
            .on_mouse_enter(move |_: &MouseEvent| enter())
            .on_mouse_leave(move |_: &MouseEvent| leave())
            .on_press(self.press())
            .focusable(false)
            .child(
                view()
                    .flex_none()
                    .w(px(4.0))
                    .h(px(20.0))
                    .rounded(px(2.0))
                    .bg(accent),
            )
    }
}

/// The ground of the cell the ring is on: a step lighter than a card.
fn focus_bg() -> AdaptiveColor {
    let s = &theme().secondary;
    AdaptiveColor::new(s.light.lighten(0.04), s.dark.lighten(0.06))
}

/// `f` of the theme, read again when the theme changes.
pub fn themed(
    f: impl Fn(&nsh_base::Theme) -> AdaptiveColor + Clone + 'static,
) -> impl Fn() -> AdaptiveColor + Clone + 'static {
    move || f(&theme())
}

/// Text of the screens: `size` points in `color`.
pub fn colored(
    content: impl IntoReactive<SharedString>,
    size: f32,
    color: impl Fn() -> AdaptiveColor + Clone + 'static,
) -> impl IntoElement {
    text(content).text_size(px(size)).text_color(color)
}

/// Text of the screens in the theme's foreground (`muted`: the second
/// line of a row).
pub fn label(content: impl IntoReactive<SharedString>, size: f32, muted: bool) -> impl IntoElement {
    colored(
        content,
        size,
        themed(move |t| {
            if muted {
                t.muted_foreground
            } else {
                t.foreground
            }
        }),
    )
}

/// A value in a row: tabular, so steps do not make it wobble.
pub fn value(content: impl IntoReactive<SharedString>) -> impl IntoElement {
    text(content)
        .text_size(px(14.0))
        .tabular_nums()
        .text_color(themed(|t| t.foreground))
}

/// The name of a control, grown to fill its row.
pub fn name(content: impl IntoReactive<SharedString>) -> View {
    view()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .child(label(content, 14.0, false))
}

/// A key cap of the footer and the strip: the button's name in a small
/// rounded box, as it is written on the pad.
pub fn keycap(key: &'static str) -> View {
    view()
        .flex_row()
        .items_center()
        .justify_center()
        .flex_shrink(0.0)
        .min_w(px(22.0))
        .h(px(20.0))
        .px(px(5.0))
        .rounded(px(5.0))
        .border_1()
        .border_color(themed(|t| t.border))
        .bg(themed(|t| t.card))
        .child(
            text(key)
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(themed(|t| t.foreground)),
        )
}

/// A chevron beside a value: the cell's arrows are on it.
fn chevron(left: bool) -> View {
    view()
        .flex_none()
        .w(px(10.0))
        .flex_row()
        .items_center()
        .justify_center()
        .child(label(
            if left { "\u{2039}" } else { "\u{203a}" },
            16.0,
            true,
        ))
}

/// A row that steps a number: Left / Right one step, L2 / R2 five, Cross
/// one up.
#[allow(clippy::too_many_arguments)]
pub fn stepper(
    ui: &Ui,
    bands: &mut Bands,
    band: usize,
    text: impl Into<SharedString>,
    help: impl Into<String>,
    shown: impl Fn() -> SharedString + Clone + 'static,
    step: impl Fn(i32) + Clone + 'static,
) -> View {
    let title: SharedString = text.into();
    let ctx = Ctx::new(ui, bands, band, CellSpec::adjust(help, step));
    ctx.shell(true, 44.0)
        .child(name(move || title.clone()))
        .child(chevron(true))
        .child(
            view()
                .flex_none()
                .w(px(84.0))
                .flex_row()
                .items_center()
                .justify_center()
                .child(value(shown)),
        )
        .child(chevron(false))
}

/// A row that switches something: Cross flips it, and the word says
/// which way it is.
pub fn toggle(
    ui: &Ui,
    bands: &mut Bands,
    band: usize,
    text: impl Into<SharedString>,
    help: impl Into<String>,
    on: impl Fn() -> bool + Clone + 'static,
    flip: impl Fn() + 'static,
) -> View {
    let title: SharedString = text.into();
    let ctx = Ctx::new(ui, bands, band, CellSpec::action(help, flip));
    let track = {
        let on = on.clone();
        move || {
            if on() { theme().primary } else { theme().muted }
        }
    };
    let thumb_at = {
        let on = on.clone();
        move || {
            if on() { px(20.0) } else { px(2.0) }
        }
    };
    let thumb = {
        let on = on.clone();
        themed(move |t| {
            if on() {
                t.primary_foreground
            } else {
                t.foreground
            }
        })
    };
    ctx.shell(true, 44.0)
        .child(name(move || title.clone()))
        .child(
            view()
                .flex_none()
                .relative()
                .w(px(40.0))
                .h(px(22.0))
                .rounded(px(11.0))
                .bg(track)
                .transition_colors()
                .child(
                    view()
                        .absolute()
                        .w(px(18.0))
                        .h(px(18.0))
                        .top(px(2.0))
                        .left(thumb_at)
                        .rounded(px(9.0))
                        .bg(thumb),
                ),
        )
        .child(
            view()
                .flex_none()
                .w(px(34.0))
                .flex_row()
                .items_center()
                .child(label(
                    move || {
                        if on() {
                            SharedString::from("On")
                        } else {
                            SharedString::from("Off")
                        }
                    },
                    13.0,
                    false,
                )),
        )
}

/// A row that cycles through choices: Left / Right one way, Cross the
/// other. `at` names the one shown.
#[allow(clippy::too_many_arguments)]
pub fn cycle(
    ui: &Ui,
    bands: &mut Bands,
    band: usize,
    text: impl Into<SharedString>,
    help: impl Into<String>,
    choices: &'static [&'static str],
    at: impl Fn() -> usize + Clone + 'static,
    pick: impl Fn(usize) + Clone + 'static,
) -> View {
    let title: SharedString = text.into();
    let step = {
        let at = at.clone();
        let pick = pick.clone();
        move |d: i32| {
            let n = choices.len() as i32;
            let next = (at() as i32 + d).rem_euclid(n);
            pick(next as usize);
        }
    };
    let ctx = Ctx::new(ui, bands, band, CellSpec::adjust(help, step));
    let shown = {
        let at = at.clone();
        move || SharedString::from(choices[at().min(choices.len() - 1)])
    };
    ctx.shell(true, 44.0)
        .child(name(move || title.clone()))
        .child(chevron(true))
        .child(
            view()
                .flex_none()
                .min_w(px(110.0))
                .flex_row()
                .items_center()
                .justify_center()
                .child(value(shown)),
        )
        .child(chevron(false))
}

/// A compact color choice in a row of swatches: Cross picks it. The
/// border is the accent color when it is the selected one, and the usual
/// focus ring when the ring rests on it.
#[allow(clippy::too_many_arguments)]
pub fn swatch(
    ui: &Ui,
    bands: &mut Bands,
    band: usize,
    text: &'static str,
    color: u32,
    selected: impl Fn() -> bool + Clone + 'static,
    help: impl Into<String>,
    run: impl Fn() + 'static,
) -> View {
    let ctx = Ctx::new(ui, bands, band, CellSpec::action(help, run));
    let look = ctx.look(true);
    let look2 = look.clone();
    let sel_border = selected.clone();
    let enter = {
        let ui = ctx.ui.clone();
        let path = ctx.path;
        move || ui.nav.hover(path, false)
    };
    let leave = {
        let ui = ctx.ui.clone();
        let path = ctx.path;
        move || ui.nav.unhover(path)
    };
    view()
        .flex_col()
        .items_center()
        .justify_center()
        .flex_shrink(0.0)
        .w(px(74.0))
        .h(px(58.0))
        .gap(px(4.0))
        .rounded(px(8.0))
        .border_1()
        .bg(move || match look() {
            Some(Look::Focus) => focus_bg(),
            Some(Look::Hover) => crate::hover_bg(),
            _ => crate::card_bg(),
        })
        .border_color(move || match look2() {
            Some(Look::Focus) => theme().ring,
            _ => {
                if sel_border() {
                    theme().primary
                } else {
                    crate::card_border()
                }
            }
        })
        .transition_colors()
        .cursor(Cursor::Pointer)
        .on_mouse_enter(move |_: &MouseEvent| enter())
        .on_mouse_leave(move |_: &MouseEvent| leave())
        .on_press(ctx.press())
        .focusable(false)
        .child(
            view()
                .flex_none()
                .w(px(26.0))
                .h(px(26.0))
                .rounded(px(13.0))
                .border_1()
                .border_color(themed(|t| t.border))
                .bg(AdaptiveColor::rgb(color, color)),
        )
        .child(label(text, 11.0, false))
}

/// A row that runs something: Cross, a press, or its chip is its verb.
/// `sub` says what it does or how it stands (it may follow a signal).
#[allow(clippy::too_many_arguments)]
pub fn action(
    ui: &Ui,
    bands: &mut Bands,
    band: usize,
    text: impl Into<SharedString>,
    sub: impl Fn() -> SharedString + Clone + 'static,
    help: impl Into<String>,
    verb: &'static str,
    run: impl Fn() + 'static,
) -> View {
    let title: SharedString = text.into();
    let ctx = Ctx::new(ui, bands, band, CellSpec::action(help, run));
    ctx.shell(true, 44.0)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_col()
                .justify_center()
                .child(label(move || title.clone(), 14.0, false))
                .child(label(sub, 12.0, true)),
        )
        .child(verb_chip(verb))
}

/// A row that stands for something but cannot be used now: shown at
/// 40 %, the ring may rest on it (its help says why), nothing presses it.
#[allow(clippy::too_many_arguments)]
pub fn unavailable(
    ui: &Ui,
    bands: &mut Bands,
    band: usize,
    text: impl Into<SharedString>,
    sub: impl Fn() -> SharedString + Clone + 'static,
    help: impl Into<String>,
    verb: &'static str,
) -> View {
    let title: SharedString = text.into();
    let ctx = Ctx::new(ui, bands, band, CellSpec::plain(&help.into()));
    ctx.shell(false, 44.0)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_col()
                .justify_center()
                .child(label(move || title.clone(), 14.0, false))
                .child(label(sub, 12.0, true)),
        )
        .child(verb_chip(verb))
}

/// The verb's chip at the end of an action row.
fn verb_chip(verb: &'static str) -> View {
    view()
        .flex_none()
        .flex_row()
        .items_center()
        .h(px(26.0))
        .px(px(10.0))
        .rounded(px(7.0))
        .border_1()
        .border_color(themed(|t| t.border))
        .bg(themed(|t| t.secondary))
        .child(label(verb, 12.0, false))
}

/// A button of the title row: a glyph in a 28 pt square.
#[allow(clippy::too_many_arguments)]
pub fn title_button(glyph: &'static str, on_press: impl Fn() + 'static) -> View {
    view()
        .flex_none()
        .flex_row()
        .items_center()
        .justify_center()
        .w(px(28.0))
        .h(px(28.0))
        .rounded(px(8.0))
        .cursor(Cursor::Pointer)
        .hover(|s| s.bg(hover_bg()))
        .active(|s| s.bg(press_bg()))
        .on_press(on_press)
        .focusable(false)
        .child(label(glyph, 14.0, true))
}

/// A step darker than a card, while pressed.
pub fn press_bg() -> AdaptiveColor {
    let s = &theme().secondary;
    AdaptiveColor::new(s.light.darken(0.20), s.dark.lighten(0.30))
}

/// A row that stands for something (a pad, a chord button): Cross opens
/// it.
#[allow(clippy::too_many_arguments)]
pub fn item(
    ui: &Ui,
    bands: &mut Bands,
    band: usize,
    text: impl IntoReactive<SharedString>,
    sub: impl IntoReactive<SharedString>,
    help: impl Into<String>,
    height: f32,
    trailing: Vec<AnyElement>,
    open: impl Fn() + 'static,
) -> View {
    let ctx = Ctx::new(ui, bands, band, CellSpec::action(help, open));
    let mut row = ctx.shell(true, height).child(
        view()
            .flex_1()
            .min_w(px(0.0))
            .flex_col()
            .justify_center()
            .gap(px(2.0))
            .child(label(text, 14.0, false))
            .child(label(sub, 12.0, true)),
    );
    for t in trailing {
        row = row.child(t);
    }
    row
}

/// A status tile: read only, so the ring never stops on it. `state` is
/// "ok", "warn" or "error", shown as a mark and a color (and the value
/// says it in words).
pub fn tile(
    title: &'static str,
    text: impl IntoReactive<SharedString>,
    state: impl Fn() -> &'static str + Clone + 'static,
) -> View {
    let tint = {
        let state = state.clone();
        themed(move |t| match state() {
            "ok" => OK,
            "warn" => WARN,
            "error" => ERROR,
            _ => t.muted_foreground,
        })
    };
    let mark = {
        let state = state.clone();
        move || {
            SharedString::from(match state() {
                "ok" => "\u{2713}",
                "warn" => "!",
                "error" => "\u{2715}",
                _ => "\u{2022}",
            })
        }
    };
    let caption = SharedString::from(title.to_uppercase());
    view()
        .flex_1()
        .min_w(px(0.0))
        .h(px(64.0))
        .flex_col()
        .justify_center()
        .gap(px(4.0))
        .pl(px(12.0))
        .pr(px(10.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(themed(|t| t.border))
        .bg(themed(|t| t.card))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(colored(mark, 12.0, tint.clone()))
                .child(colored(
                    move || caption.clone(),
                    11.0,
                    themed(|t| t.muted_foreground),
                )),
        )
        .child(label(text, 14.0, false))
}

/// A line between bands or above the footer: a message, or an alert (`
/// alert`: its edge and ground say so too).
pub fn banner(text: impl IntoReactive<SharedString>, alert: bool) -> View {
    view()
        .w_full()
        .flex_shrink(0.0)
        .h(px(26.0))
        .flex_row()
        .items_center()
        .px(px(10.0))
        .rounded(px(7.0))
        .border_1()
        .border_color(themed(move |t| if alert { ERROR } else { t.border }))
        .bg(themed(
            move |t| {
                if alert { ERROR.opacity(0.12) } else { t.card }
            },
        ))
        .child(label(text, 12.0, false))
}

/// The status colors, legible on either theme (a mark says the same).
pub const OK: AdaptiveColor = AdaptiveColor::rgb(0x16a34a, 0x4ade80);
pub const WARN: AdaptiveColor = AdaptiveColor::rgb(0xd97706, 0xfbbf24);
pub const ERROR: AdaptiveColor = AdaptiveColor::rgb(0xdc2626, 0xf87171);

/// A bar that fills with a share (0..=1); the number beside it says the
/// same, and both take the state's color ("ok", "warn", "error").
pub fn meter(
    share: impl Fn() -> f32 + Clone + 'static,
    state: impl Fn() -> &'static str + Clone + 'static,
) -> View {
    let tint = {
        let state = state.clone();
        themed(move |t| match state() {
            "ok" => OK,
            "warn" => WARN,
            "error" => ERROR,
            _ => t.muted_foreground,
        })
    };
    let fill = {
        let share = share.clone();
        move || {
            let pct = (share() * 100.0).round().clamp(0.0, 100.0);
            SharedString::from(format!("{pct:.0}%"))
        }
    };
    let width = {
        let share = share.clone();
        move || px(72.0 * share().clamp(0.0, 1.0))
    };
    view()
        .flex_none()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(
            view()
                .w(px(72.0))
                .h(px(6.0))
                .rounded(px(3.0))
                .overflow_hidden()
                .bg(themed(|t| t.muted))
                .child(view().h_full().rounded(px(3.0)).bg(tint).w(width)),
        )
        .child(label(fill, 12.0, true))
}
