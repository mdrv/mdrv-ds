//! The controls of the screens. Each is one cell of a band: it shows the
//! focus ring when the navigation's path is on it, and its cell says what
//! Cross and the arrows do on it (the footer repeats that). Nothing here
//! is a stop of the engine's own focus (the dashboard keeps its own), and
//! a press reaches the innermost view that listens: a stepper's pill
//! zones step on their own, and the row around them only takes the ring.

use std::sync::Arc;

use nsh_base::theme;
use nsh_core::prelude::*;

use crate::nav::{Band, CellSpec, Nav, Path};
use crate::theme::{card_bg, card_border, hover_bg};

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
    pub nav: Arc<Nav>,
    pub path: Path,
    /// A cell of the open panel (not of the screen under it).
    pub in_sheet: bool,
}

impl Ctx {
    /// The next cell of `band`: `cell` says what Cross and the arrows do
    /// on it.
    pub fn new(nav: &Arc<Nav>, bands: &mut Bands, band: usize, cell: CellSpec) -> Self {
        let (band, cell) = bands.push(band, cell);
        Self {
            nav: nav.clone(),
            path: Path {
                tab: nav.tab().get(),
                page: bands.page,
                band,
                cell,
            },
            in_sheet: false,
        }
    }

    /// The same for a cell of the open panel.
    pub fn in_sheet(nav: &Arc<Nav>, bands: &mut Bands, band: usize, cell: CellSpec) -> Self {
        let mut ctx = Self::new(nav, bands, band, cell);
        ctx.in_sheet = true;
        ctx
    }

    /// Whether the ring is on this cell.
    pub fn focused(&self) -> impl Fn() -> bool + Clone + 'static {
        let nav = self.nav.clone();
        let path = self.path;
        let in_sheet = self.in_sheet;
        move || {
            if in_sheet {
                nav.focused_in_sheet(path.band, path.cell)
            } else {
                nav.focused(path.page, path.band, path.cell)
            }
        }
    }

    fn look(&self, enabled: bool) -> impl Fn() -> Option<Look> + Clone + 'static {
        let focused = self.focused();
        let nav = self.nav.clone();
        let path = self.path;
        let in_sheet = self.in_sheet;
        move || {
            if !enabled {
                None
            } else if focused() {
                Some(Look::Focus)
            } else if nav.hovered(path, in_sheet) {
                Some(Look::Hover)
            } else {
                Some(Look::Rest)
            }
        }
    }

    /// A press: the ring comes here, then what Cross does on it.
    fn press(&self) -> impl Fn() + Clone + 'static {
        let nav = self.nav.clone();
        let path = self.path;
        move || {
            nav.focus_on(path);
            nav.confirm();
        }
    }

    /// The press of a stepper's row: the ring comes here and nothing else
    /// runs (its pill's zones do the stepping).
    fn focus_press(&self) -> impl Fn() + Clone + 'static {
        let nav = self.nav.clone();
        let path = self.path;
        focus_only_press(move || nav.focus_on(path))
    }

    /// The row of a control with `press` on it where [`Self::shell`]
    /// would put the cell's confirm (a stepper's row only takes the
    /// ring). The rest is the same: the ground of its state (the ring's
    /// fill and edge, the accent bar on its left, the pointer's).
    /// Disabled it is shown at 40 % and takes nothing.
    pub fn shell_with(
        &self,
        enabled: bool,
        height: f32,
        press: impl Fn() + Clone + 'static,
    ) -> View {
        let look = self.look(enabled);
        let border = {
            let look = look.clone();
            move || match look() {
                Some(Look::Focus) => theme().ring,
                _ => card_border(),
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
            let nav = self.nav.clone();
            let path = self.path;
            let in_sheet = self.in_sheet;
            move || nav.hover(path, in_sheet)
        };
        let leave = {
            let nav = self.nav.clone();
            let path = self.path;
            move || nav.unhover(path)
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
                Some(Look::Hover) => hover_bg(),
                Some(Look::Rest) => card_bg(),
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
            .on_press(press)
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

    /// The row of a control: the ground of its state (the ring's fill and
    /// edge, the accent bar on its left, the pointer's) and the press:
    /// the ring comes here, then what Cross does on it. Disabled it is
    /// shown at 40 % and takes nothing.
    pub fn shell(&self, enabled: bool, height: f32) -> View {
        self.shell_with(enabled, height, self.press())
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

/// A press that only moves the ring (`focus`): a stepper's row takes it
/// and steps nowhere (its pill's zones do). Small and apart so a test
/// can run it without a view.
fn focus_only_press(focus: impl Fn() + Clone + 'static) -> impl Fn() + Clone + 'static {
    move || focus()
}

/// A press on a stepper's pill zone: the ring comes to the row
/// (`focus`), then `step` takes `delta` (the minus zone `-1`, the plus
/// one `1`). Small and apart so a test can run it without a view.
fn step_press(
    focus: impl Fn() + Clone + 'static,
    step: impl Fn(i32) + Clone + 'static,
    delta: i32,
) -> impl Fn() + Clone + 'static {
    move || {
        focus();
        step(delta);
    }
}

/// A half of a stepper's pill: its glyph over the pointer's ground, and
/// its own press (it never reaches the row's).
fn step_zone(glyph: &'static str, press: impl Fn() + Clone + 'static) -> View {
    view()
        .flex_none()
        .w(px(32.0))
        .h_full()
        .flex_row()
        .items_center()
        .justify_center()
        .cursor(Cursor::Pointer)
        .hover(|s| s.bg(hover_bg()))
        .active(|s| s.bg(press_bg()))
        .on_press(press)
        .focusable(false)
        .child(label(glyph, 16.0, true))
}

/// A row that steps a number: Left / Right one step, L2 / R2 five, Cross
/// one up. The pill at its end steps under the pointer too (its minus
/// and plus zones); a press on the row itself only moves the ring there.
///
/// Build one with [`Stepper::new`] and its setters, then [`Stepper::mount`]
/// puts its cell in a band and hands back the row.
#[non_exhaustive]
pub struct Stepper {
    text: SharedString,
    help: String,
    shown: Arc<dyn Fn() -> SharedString>,
    step: Arc<dyn Fn(i32)>,
    band: Option<usize>,
}

impl Stepper {
    /// A stepper with `text` as its name; the value shows nothing and a
    /// step does nothing until the setters say otherwise.
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            help: String::new(),
            shown: Arc::new(|| SharedString::from("")),
            step: Arc::new(|_| {}),
            band: None,
        }
    }

    /// What the stepper does, for the help panel.
    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = help.into();
        self
    }

    /// The value it shows beside its pill (a closure over the app's
    /// state, so a step shows at once).
    pub fn value(mut self, shown: impl Fn() -> SharedString + Clone + 'static) -> Self {
        self.shown = Arc::new(shown);
        self
    }

    /// What one step does: it takes `-1` from the minus zone (and Left),
    /// `1` from the plus one (and Right; L2 / R2 five).
    pub fn step(mut self, step: impl Fn(i32) + Clone + 'static) -> Self {
        self.step = Arc::new(step);
        self
    }

    /// Joins an existing band of `bands` instead of starting one of its
    /// own (the default): for the controls a row shares.
    pub fn band(mut self, band: usize) -> Self {
        self.band = Some(band);
        self
    }

    /// Adds the stepper's cell to a band of `bands` (a fresh one unless
    /// [`Self::band`] named one) and hands back its row.
    pub fn mount(self, nav: &Arc<Nav>, bands: &mut Bands) -> View {
        let Self {
            text,
            help,
            shown,
            step,
            band,
        } = self;
        let band = band.unwrap_or_else(|| bands.band());
        let step_cell = {
            let s = step.clone();
            move |d: i32| s(d)
        };
        let ctx = Ctx::new(nav, bands, band, CellSpec::adjust(help, step_cell));
        let focus = ctx.focus_press();
        let minus = step_press(
            focus.clone(),
            {
                let s = step.clone();
                move |d: i32| s(d)
            },
            -1,
        );
        let plus = step_press(focus.clone(), move |d: i32| step(d), 1);
        ctx.shell_with(true, 44.0, focus)
            .child(name(move || text.clone()))
            .child(
                view()
                    .flex_none()
                    .flex_row()
                    .items_center()
                    .h(px(30.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(card_border())
                    .overflow_hidden()
                    .child(step_zone("\u{2212}", minus))
                    .child(
                        view()
                            .flex_none()
                            .w(px(84.0))
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .child(value(move || shown())),
                    )
                    .child(step_zone("+", plus)),
            )
    }
}

/// A row that switches something: Cross flips it, and the word says
/// which way it is.
///
/// Build one with [`Toggle::new`] and its setters, then [`Toggle::mount`]
/// puts its cell in a band and hands back the row.
#[non_exhaustive]
pub struct Toggle {
    text: SharedString,
    help: String,
    at: Arc<dyn Fn() -> bool>,
    flip: Arc<dyn Fn()>,
    band: Option<usize>,
}

impl Toggle {
    /// A toggle with `text` as its name; it reads as off and does
    /// nothing until the setters say otherwise.
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            help: String::new(),
            at: Arc::new(|| false),
            flip: Arc::new(|| {}),
            band: None,
        }
    }

    /// What the toggle does, for the help panel.
    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = help.into();
        self
    }

    /// Whether it is on (a closure over the app's state, so a flip
    /// shows at once).
    pub fn at(mut self, at: impl Fn() -> bool + Clone + 'static) -> Self {
        self.at = Arc::new(at);
        self
    }

    /// What a flip does: Cross on the row, or a press on the track.
    pub fn flip(mut self, flip: impl Fn() + 'static) -> Self {
        self.flip = Arc::new(flip);
        self
    }

    /// Joins an existing band of `bands` instead of starting one of its
    /// own (the default): for the controls a row shares.
    pub fn band(mut self, band: usize) -> Self {
        self.band = Some(band);
        self
    }

    /// Adds the toggle's cell to a band of `bands` (a fresh one unless
    /// [`Self::band`] named one) and hands back its row.
    pub fn mount(self, nav: &Arc<Nav>, bands: &mut Bands) -> View {
        let Self {
            text,
            help,
            at,
            flip,
            band,
        } = self;
        let band = band.unwrap_or_else(|| bands.band());
        let ctx = Ctx::new(nav, bands, band, CellSpec::action(help, move || flip()));
        let on = at;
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
            .child(name(move || text.clone()))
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
}

/// A row that cycles through choices: Left / Right one way, Cross the
/// other. `at` names the one shown.
///
/// Build one with [`Cycle::new`] and its setters, then [`Cycle::mount`]
/// puts its cell in a band and hands back the row.
#[non_exhaustive]
pub struct Cycle {
    text: SharedString,
    help: String,
    choices: &'static [&'static str],
    at: Arc<dyn Fn() -> usize>,
    pick: Arc<dyn Fn(usize)>,
    band: Option<usize>,
}

impl Cycle {
    /// A cycle with `text` as its name and no choices; the setters give
    /// it the choices, where it stands and what a pick does.
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            help: String::new(),
            choices: &[],
            at: Arc::new(|| 0),
            pick: Arc::new(|_| {}),
            band: None,
        }
    }

    /// What the cycle does, for the help panel.
    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = help.into();
        self
    }

    /// What it cycles through.
    pub fn choices(mut self, choices: &'static [&'static str]) -> Self {
        self.choices = choices;
        self
    }

    /// The choice it stands at (a closure over the app's state, so a
    /// pick shows at once).
    pub fn at(mut self, at: impl Fn() -> usize + Clone + 'static) -> Self {
        self.at = Arc::new(at);
        self
    }

    /// What picking does: it takes the index the cycle lands on.
    pub fn pick(mut self, pick: impl Fn(usize) + Clone + 'static) -> Self {
        self.pick = Arc::new(pick);
        self
    }

    /// Joins an existing band of `bands` instead of starting one of its
    /// own (the default): for the controls a row shares.
    pub fn band(mut self, band: usize) -> Self {
        self.band = Some(band);
        self
    }

    /// Adds the cycle's cell to a band of `bands` (a fresh one unless
    /// [`Self::band`] named one) and hands back its row.
    pub fn mount(self, nav: &Arc<Nav>, bands: &mut Bands) -> View {
        let Self {
            text,
            help,
            choices,
            at,
            pick,
            band,
        } = self;
        let band = band.unwrap_or_else(|| bands.band());
        let step = {
            let at = at.clone();
            let pick = pick.clone();
            move |d: i32| {
                let n = choices.len() as i32;
                if n > 0 {
                    let next = (at() as i32 + d).rem_euclid(n);
                    pick(next as usize);
                }
            }
        };
        let ctx = Ctx::new(nav, bands, band, CellSpec::adjust(help, step));
        let shown = {
            move || {
                SharedString::from(
                    choices
                        .get(at().min(choices.len().saturating_sub(1)))
                        .copied()
                        .unwrap_or(""),
                )
            }
        };
        ctx.shell(true, 44.0)
            .child(name(move || text.clone()))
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
}

/// A compact color choice in a row of swatches: Cross picks it. The
/// border is the accent color when it is the selected one, and the usual
/// focus ring when the ring rests on it. The swatches of one strip join
/// one band ([`Self::band`]), so Left / Right walks them.
///
/// Build one with [`Swatch::new`] and its setters, then [`Swatch::mount`]
/// puts its cell in a band and hands back the tile.
#[non_exhaustive]
pub struct Swatch {
    text: SharedString,
    color: u32,
    selected: Arc<dyn Fn() -> bool>,
    help: String,
    run: Arc<dyn Fn()>,
    band: Option<usize>,
}

impl Swatch {
    /// A swatch with `text` under it, in black; it reads as unselected
    /// and does nothing until the setters say otherwise.
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            color: 0x000000,
            selected: Arc::new(|| false),
            help: String::new(),
            run: Arc::new(|| {}),
            band: None,
        }
    }

    /// The color it shows, as `0xRRGGBB`.
    pub fn color(mut self, color: u32) -> Self {
        self.color = color;
        self
    }

    /// Whether it is the picked one of its strip (a closure over the
    /// app's state).
    pub fn selected(mut self, selected: impl Fn() -> bool + Clone + 'static) -> Self {
        self.selected = Arc::new(selected);
        self
    }

    /// What the swatch does, for the help panel.
    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = help.into();
        self
    }

    /// What a pick does: Cross on the swatch, or a press on it.
    pub fn run(mut self, run: impl Fn() + 'static) -> Self {
        self.run = Arc::new(run);
        self
    }

    /// Joins the band an earlier [`Bands::band`] made: the strip the
    /// swatches share, so Left / Right walks them. Without it a swatch
    /// starts a band of its own.
    pub fn band(mut self, band: usize) -> Self {
        self.band = Some(band);
        self
    }

    /// Adds the swatch's cell to a band of `bands` (a fresh one unless
    /// [`Self::band`] named one) and hands back its tile.
    pub fn mount(self, nav: &Arc<Nav>, bands: &mut Bands) -> View {
        let Self {
            text,
            color,
            selected,
            help,
            run,
            band,
        } = self;
        let band = band.unwrap_or_else(|| bands.band());
        let ctx = Ctx::new(nav, bands, band, CellSpec::action(help, move || run()));
        let look = ctx.look(true);
        let look2 = look.clone();
        let sel_border = selected.clone();
        let enter = {
            let nav = ctx.nav.clone();
            let path = ctx.path;
            move || nav.hover(path, false)
        };
        let leave = {
            let nav = ctx.nav.clone();
            let path = ctx.path;
            move || nav.unhover(path)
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
                Some(Look::Hover) => hover_bg(),
                _ => card_bg(),
            })
            .border_color(move || match look2() {
                Some(Look::Focus) => theme().ring,
                _ => {
                    if sel_border() {
                        theme().primary
                    } else {
                        card_border()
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
            .child(label(move || text.clone(), 11.0, false))
    }
}

/// A row that runs something: Cross, a press, or its chip is its verb.
/// `sub` says what it does or how it stands (it may follow a signal).
///
/// Build one with [`Action::new`] and its setters, then [`Action::mount`]
/// puts its cell in a band and hands back the row.
#[non_exhaustive]
pub struct Action {
    text: SharedString,
    sub: Arc<dyn Fn() -> SharedString>,
    help: String,
    verb: &'static str,
    run: Arc<dyn Fn()>,
    band: Option<usize>,
}

impl Action {
    /// An action with `text` as its name; its subtitle says nothing, its
    /// chip is empty and it does nothing until the setters say otherwise.
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            sub: Arc::new(|| SharedString::from("")),
            help: String::new(),
            verb: "",
            run: Arc::new(|| {}),
            band: None,
        }
    }

    /// What it says under its name (a closure over the app's state).
    #[allow(clippy::should_implement_trait)]
    pub fn sub(mut self, sub: impl Fn() -> SharedString + Clone + 'static) -> Self {
        self.sub = Arc::new(sub);
        self
    }

    /// What the action does, for the help panel.
    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = help.into();
        self
    }

    /// The chip's word at the end of the row.
    pub fn verb(mut self, verb: &'static str) -> Self {
        self.verb = verb;
        self
    }

    /// What it runs (Cross on the row, or a press on it).
    pub fn run(mut self, run: impl Fn() + 'static) -> Self {
        self.run = Arc::new(run);
        self
    }

    /// Joins an existing band of `bands` instead of starting one of its
    /// own (the default): for the controls a row shares.
    pub fn band(mut self, band: usize) -> Self {
        self.band = Some(band);
        self
    }

    /// Adds the action's cell to a band of `bands` (a fresh one unless
    /// [`Self::band`] named one) and hands back its row.
    pub fn mount(self, nav: &Arc<Nav>, bands: &mut Bands) -> View {
        let Self {
            text,
            sub,
            help,
            verb,
            run,
            band,
        } = self;
        let band = band.unwrap_or_else(|| bands.band());
        let ctx = Ctx::new(nav, bands, band, CellSpec::action(help, move || run()));
        ctx.shell(true, 44.0)
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex_col()
                    .justify_center()
                    .child(label(move || text.clone(), 14.0, false))
                    .child(label(move || sub(), 12.0, true)),
            )
            .child(verb_chip(verb))
    }
}

/// A row that stands for something but cannot be used now: shown at
/// 40 %, the ring may rest on it (its help says why), nothing presses it.
///
/// Build one with [`Unavailable::new`] and its setters, then
/// [`Unavailable::mount`] puts its cell in a band and hands back the row.
#[non_exhaustive]
pub struct Unavailable {
    text: SharedString,
    sub: Arc<dyn Fn() -> SharedString>,
    help: String,
    verb: &'static str,
    band: Option<usize>,
}

impl Unavailable {
    /// An unavailable row with `text` as its name; its subtitle says
    /// nothing and its chip is empty until the setters say otherwise.
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            sub: Arc::new(|| SharedString::from("")),
            help: String::new(),
            verb: "",
            band: None,
        }
    }

    /// What it says under its name (a closure over the app's state).
    #[allow(clippy::should_implement_trait)]
    pub fn sub(mut self, sub: impl Fn() -> SharedString + Clone + 'static) -> Self {
        self.sub = Arc::new(sub);
        self
    }

    /// Why it cannot be used, for the help panel.
    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = help.into();
        self
    }

    /// The chip's word at the end of the row.
    pub fn verb(mut self, verb: &'static str) -> Self {
        self.verb = verb;
        self
    }

    /// Joins an existing band of `bands` instead of starting one of its
    /// own (the default): for the controls a row shares.
    pub fn band(mut self, band: usize) -> Self {
        self.band = Some(band);
        self
    }

    /// Adds the row's cell to a band of `bands` (a fresh one unless
    /// [`Self::band`] named one) and hands back the row.
    pub fn mount(self, nav: &Arc<Nav>, bands: &mut Bands) -> View {
        let Self {
            text,
            sub,
            help,
            verb,
            band,
        } = self;
        let band = band.unwrap_or_else(|| bands.band());
        let ctx = Ctx::new(nav, bands, band, CellSpec::plain(&help));
        ctx.shell(false, 44.0)
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex_col()
                    .justify_center()
                    .child(label(move || text.clone(), 14.0, false))
                    .child(label(move || sub(), 12.0, true)),
            )
            .child(verb_chip(verb))
    }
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
///
/// Build one with [`Item::new`] and its setters, then [`Item::mount`]
/// puts its cell in a band and hands back the row.
#[non_exhaustive]
pub struct Item {
    text: SharedString,
    sub: Arc<dyn Fn() -> SharedString>,
    help: String,
    height: f32,
    trailing: Vec<AnyElement>,
    open: Arc<dyn Fn()>,
    band: Option<usize>,
}

impl Item {
    /// An item with `text` as its name; nothing under it, a row of the
    /// usual height and nothing after it until the setters say otherwise.
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            sub: Arc::new(|| SharedString::from("")),
            help: String::new(),
            height: 44.0,
            trailing: Vec::new(),
            open: Arc::new(|| {}),
            band: None,
        }
    }

    /// What it says under its name (a closure over the app's state).
    #[allow(clippy::should_implement_trait)]
    pub fn sub(mut self, sub: impl Fn() -> SharedString + Clone + 'static) -> Self {
        self.sub = Arc::new(sub);
        self
    }

    /// What opening it is for, for the help panel.
    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = help.into();
        self
    }

    /// The row's height, in points (44 by default).
    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    /// The elements after its text, at the row's end.
    pub fn trailing(mut self, trailing: Vec<AnyElement>) -> Self {
        self.trailing = trailing;
        self
    }

    /// What opening it does (Cross on the row, or a press on it).
    pub fn open(mut self, open: impl Fn() + 'static) -> Self {
        self.open = Arc::new(open);
        self
    }

    /// Joins an existing band of `bands` instead of starting one of its
    /// own (the default): for the controls a row shares.
    pub fn band(mut self, band: usize) -> Self {
        self.band = Some(band);
        self
    }

    /// Adds the item's cell to a band of `bands` (a fresh one unless
    /// [`Self::band`] named one) and hands back its row.
    pub fn mount(self, nav: &Arc<Nav>, bands: &mut Bands) -> View {
        let Self {
            text,
            sub,
            help,
            height,
            trailing,
            open,
            band,
        } = self;
        let band = band.unwrap_or_else(|| bands.band());
        let ctx = Ctx::new(nav, bands, band, CellSpec::action(help, move || open()));
        let mut row = ctx.shell(true, height).child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_col()
                .justify_center()
                .gap(px(2.0))
                .child(label(move || text.clone(), 14.0, false))
                .child(label(move || sub(), 12.0, true)),
        );
        for t in trailing {
            row = row.child(t);
        }
        row
    }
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

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use super::*;

    /// What a handler made under the test: the presses (the ring coming
    /// to the row) and the deltas of the steps, in order. A stand-in for
    /// the navigation and the row's step closure, which need the app's
    /// reactive graph and cannot be built in a plain test.
    struct Recorder {
        presses: Rc<Cell<usize>>,
        deltas: Rc<Cell<Vec<i32>>>,
    }

    impl Recorder {
        fn new() -> Self {
            Self {
                presses: Rc::new(Cell::new(0)),
                deltas: Rc::new(Cell::new(Vec::new())),
            }
        }

        /// The focus-only press the row itself takes: the ring comes
        /// here, nothing steps.
        fn focus(&self) -> impl Fn() + Clone + 'static {
            let presses = self.presses.clone();
            move || presses.set(presses.get() + 1)
        }

        /// The step closure of a row.
        fn step(&self) -> impl Fn(i32) + Clone + 'static {
            let deltas = self.deltas.clone();
            move |d| {
                let mut seen = deltas.take();
                seen.push(d);
                deltas.set(seen);
            }
        }

        /// How many presses came through.
        fn press_count(&self) -> usize {
            self.presses.get()
        }

        /// The deltas stepped so far.
        fn stepped(&self) -> Vec<i32> {
            self.deltas.take()
        }
    }

    #[test]
    fn the_minus_zone_steps_minus_one_once() {
        let recorder = Recorder::new();
        let press = step_press(recorder.focus(), recorder.step(), -1);
        press();
        assert_eq!(recorder.stepped(), vec![-1]);
        assert_eq!(recorder.press_count(), 1, "the ring came to the row first");
    }

    #[test]
    fn the_plus_zone_steps_one_once() {
        let recorder = Recorder::new();
        let press = step_press(recorder.focus(), recorder.step(), 1);
        press();
        assert_eq!(recorder.stepped(), vec![1]);
        assert_eq!(recorder.press_count(), 1, "the ring came to the row first");
    }

    #[test]
    fn the_rows_press_moves_only_the_ring() {
        let recorder = Recorder::new();
        // The row's press, as `Ctx::focus_press` builds it: focus alone,
        // never a step (the stand-in stands in for `ui.nav.focus_on`).
        let press = focus_only_press(recorder.focus());
        press();
        press();
        assert_eq!(recorder.stepped(), Vec::<i32>::new(), "no step, ever");
        assert_eq!(recorder.press_count(), 2);
    }
}
