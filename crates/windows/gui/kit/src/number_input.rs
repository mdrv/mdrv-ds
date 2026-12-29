//! The number row that scrubs like Blender's: a press on the row or the
//! pill's value zone and a horizontal drag carries the value (Shift for
//! fine steps), the pill's minus and plus zones still step on their own
//! taps, and a plain click on the value zone asks the app to open its
//! type-in sheet. One gesture is one commit: the drag shows a pending
//! value, and the app writes once, at the release.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use nsh_core::input::PAN_SLOP;
use nsh_core::prelude::*;

use crate::nav::{CellSpec, Nav};
use crate::theme::{card_border, hover_bg};
use crate::widgets::{Bands, Ctx, label, name, press_bg, value};

/// The points one step of a drag costs (`fine`: six times that, while
/// Shift is down).
const DRAG_PX: f64 = 12.0;
const DRAG_PX_FINE: f64 = 36.0;

/// What a gesture shares while it lasts: the horizontal points since
/// its grant and whether it grew past the slop into a drag. The row and
/// the value zone both carry it (one claimant owns a gesture), so a row
/// drag and a value drag behave the same.
#[derive(Default)]
struct Drag {
    travel: f64,
    engaged: bool,
}

/// How many steps `travel` points of horizontal drag carry since the
/// grant: none before the slop, then one every [`DRAG_PX`] points,
/// signed by the drag's way. `fine`: Shift is down, a step costs six
/// times the points.
fn drag_units(travel: f64, fine: bool) -> i64 {
    let px = if fine { DRAG_PX_FINE } else { DRAG_PX };
    let gone = travel.abs() - f64::from(PAN_SLOP.0);
    if gone <= 0.0 {
        return 0;
    }
    let units = (gone / px).floor() as i64;
    if travel < 0.0 { -units } else { units }
}

/// The value `units` steps from `anchor` shows and commits: held inside
/// `min`..`max`.
fn drag_pending(anchor: f64, units: i64, step: f64, min: f64, max: f64) -> f64 {
    (anchor + units as f64 * step).clamp(min, max)
}

/// A half of the pill: its glyph over the pointer's ground. It claims
/// the touch (a grant brings the ring, a release steps; a drag never
/// starts here) and dims when its way is at a limit (`dim`).
fn zone(
    glyph: &'static str,
    dim: impl Fn() -> bool + Clone + 'static,
    grant: impl Fn(&ResponderEvent) + Clone + 'static,
    release: impl Fn(&ResponderEvent) + Clone + 'static,
) -> View {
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
        .opacity(move || if dim() { 0.4_f32 } else { 1.0_f32 })
        .claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
        .keep_touches(true)
        .on_responder_grant(grant)
        .on_responder_release(release)
        .focusable(false)
        .child(label(glyph, 16.0, true))
}

/// A row that shows and changes a number: Left / Right one step, L2 /
/// R2 five, Cross one up; under the pointer the row or the pill's value
/// zone drags the value along its travel (Blender's scrub, Shift for
/// fine steps), a plain click on the value zone asks [`Self::click`]
/// (the app's type-in sheet), and the pill's minus and plus zones step
/// on their own taps, dimmed at a limit. A drag shows a pending value
/// while it lasts and commits exactly once, at its release: the app
/// gets one write per gesture and shows the value it reads back.
///
/// Build one with [`NumberInput::new`] and its setters, then
/// [`NumberInput::mount`] puts its cell in a band and hands back the
/// row.
#[non_exhaustive]
pub struct NumberInput {
    text: SharedString,
    help: String,
    shown: Arc<dyn Fn() -> SharedString>,
    anchor: Arc<dyn Fn() -> f64>,
    range: (f64, f64),
    step: f64,
    format: Arc<dyn Fn(f64) -> SharedString>,
    change: Arc<dyn Fn(f64)>,
    click: Arc<dyn Fn()>,
    band: Option<usize>,
}

impl NumberInput {
    /// A number row with `text` as its name; the value shows nothing,
    /// the anchor does not move and a commit lands nowhere until the
    /// setters say otherwise.
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            help: String::new(),
            shown: Arc::new(|| SharedString::from("")),
            anchor: Arc::new(|| 0.0),
            range: (0.0, 0.0),
            step: 1.0,
            format: Arc::new(|at: f64| SharedString::from(at.to_string())),
            change: Arc::new(|_| {}),
            click: Arc::new(|| {}),
            band: None,
        }
    }

    /// What the row does, for the help panel.
    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = help.into();
        self
    }

    /// What it shows at rest (a closure over the app's state, so a
    /// write shows at once). While a drag lasts, [`Self::format`] shows
    /// instead.
    pub fn value(mut self, shown: impl Fn() -> SharedString + Clone + 'static) -> Self {
        self.shown = Arc::new(shown);
        self
    }

    /// The number as it is right now: where a drag starts and what a
    /// step (and the zones' taps) moves from.
    pub fn anchor(mut self, anchor: impl Fn() -> f64 + Clone + 'static) -> Self {
        self.anchor = Arc::new(anchor);
        self
    }

    /// Where the value is held: a drag and every step clamp into it.
    pub fn range(mut self, min: f64, max: f64) -> Self {
        self.range = (min, max);
        self
    }

    /// One step: a zone's tap and Left / Right (L2 / R2 five of them).
    pub fn step(mut self, step: f64) -> Self {
        self.step = step;
        self
    }

    /// How a drag's pending value shows while the drag lasts.
    pub fn format(mut self, format: impl Fn(f64) -> SharedString + Clone + 'static) -> Self {
        self.format = Arc::new(format);
        self
    }

    /// What one commit does: a drag's release (once per gesture) and
    /// every step. It takes the absolute value; the app writes it and
    /// reads it back.
    pub fn on_change(mut self, change: impl Fn(f64) + Clone + 'static) -> Self {
        self.change = Arc::new(change);
        self
    }

    /// What a plain click on the value zone does (it never fires when
    /// the click grew into a drag): the app's type-in sheet.
    pub fn click(mut self, click: impl Fn() + Clone + 'static) -> Self {
        self.click = Arc::new(click);
        self
    }

    /// Joins an existing band of `bands` instead of starting one of its
    /// own (the default): for the controls a row shares.
    pub fn band(mut self, band: usize) -> Self {
        self.band = Some(band);
        self
    }

    /// Adds the row's cell to a band of `bands` (a fresh one unless
    /// [`Self::band`] named one) and hands back its row.
    pub fn mount(self, nav: &Arc<Nav>, bands: &mut Bands) -> View {
        let Self {
            text,
            help,
            shown,
            anchor,
            range: (min, max),
            step,
            format,
            change,
            click,
            band,
        } = self;
        let band = band.unwrap_or_else(|| bands.band());
        // The nav cell is the one the rows have always had, byte for
        // byte: the arrows and Cross (and L2 / R2, fivefold) move the
        // anchor and commit the absolute result.
        // Cross (and L2 / R2, fivefold) move the anchor and commit the
        // absolute result.
        let step_cell = {
            let anchor = anchor.clone();
            let change = change.clone();
            move |d: i32| change(drag_pending(anchor(), d as i64, step, min, max))
        };
        let ctx = Ctx::new(nav, bands, band, CellSpec::adjust(help, step_cell));
        let focus = ctx.focus_press();
        let drag = Rc::new(RefCell::new(Drag::default()));
        let pending: Signal<Option<f64>> = signal(None);
        // What a grant does wherever it lands: a fresh gesture and the
        // ring on the row.
        let grant = {
            let nav = nav.clone();
            let path = ctx.path;
            let drag = drag.clone();
            move |_: &ResponderEvent| {
                pending.set(None);
                *drag.borrow_mut() = Drag::default();
                nav.focus_on(path);
            }
        };
        // The drag itself, on the row and the value zone: the travel
        // since the grant carries steps (Shift for fine ones), and past
        // the slop the pending value follows.
        let engage = {
            let drag = drag.clone();
            let anchor = anchor.clone();
            move |e: &ResponderEvent| {
                let travel = f64::from(e.gesture.delta.x.0);
                let fine = e.modifiers.shift;
                let mut d = drag.borrow_mut();
                d.travel = travel;
                if !d.engaged && travel.abs() > f64::from(PAN_SLOP.0) {
                    d.engaged = true;
                }
                if d.engaged {
                    let units = drag_units(d.travel, fine);
                    pending.set(Some(drag_pending(anchor(), units, step, min, max)));
                }
            }
        };
        // The row's release: a drag commits once, a tap was only a ring
        // move (the shell's press does that).
        let release_row = {
            let drag = drag.clone();
            let change = change.clone();
            move |_: &ResponderEvent| {
                let engaged = drag.borrow().engaged;
                if engaged && let Some(at) = pending.get_untracked() {
                    change(at);
                }
                pending.set(None);
                *drag.borrow_mut() = Drag::default();
            }
        };
        // The value zone's release: a drag commits once; a tap asks for
        // the type-in sheet.
        let release_value = {
            let drag = drag.clone();
            let change = change.clone();
            let click = click.clone();
            move |_: &ResponderEvent| {
                let engaged = drag.borrow().engaged;
                if !engaged {
                    click();
                } else if let Some(at) = pending.get_untracked() {
                    change(at);
                }
                pending.set(None);
                *drag.borrow_mut() = Drag::default();
            }
        };
        // A gesture taken away: the pending value goes, nothing runs.
        let clear = {
            let drag = drag.clone();
            move |_: &ResponderEvent| {
                pending.set(None);
                *drag.borrow_mut() = Drag::default();
            }
        };
        // What the value zone shows: a drag's pending number while it
        // lasts, the app's value at rest.
        let shown_label = {
            let shown = shown.clone();
            let format = format.clone();
            move || match pending.get() {
                Some(at) => format(at),
                None => shown(),
            }
        };
        let value_zone = view()
            .flex_none()
            .w(px(84.0))
            .flex_row()
            .items_center()
            .justify_center()
            .cursor(Cursor::EwResize)
            .claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
            .keep_touches(true)
            .on_responder_grant(grant.clone())
            .on_responder_move(engage.clone())
            .on_responder_release(release_value)
            .on_responder_terminate(clear.clone())
            .child(value(shown_label));
        let minus = zone(
            "\u{2212}",
            {
                let anchor = anchor.clone();
                move || anchor() <= min
            },
            grant.clone(),
            {
                let anchor = anchor.clone();
                let change = change.clone();
                move |_: &ResponderEvent| change(drag_pending(anchor(), -1, step, min, max))
            },
        );
        let plus = zone(
            "+",
            {
                let anchor = anchor.clone();
                move || anchor() >= max
            },
            grant.clone(),
            {
                let anchor = anchor.clone();
                let change = change.clone();
                move |_: &ResponderEvent| change(drag_pending(anchor(), 1, step, min, max))
            },
        );
        ctx.shell_with(true, 44.0, focus)
            .cursor(Cursor::EwResize)
            .claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
            .keep_touches(true)
            .on_responder_grant(grant)
            .on_responder_move(engage)
            .on_responder_release(release_row)
            .on_responder_terminate(clear)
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
                    .child(minus)
                    .child(value_zone)
                    .child(plus),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_wait_for_the_slop() {
        // The slop is 6.0 points: travel under (or at) it carries no
        // step, either way.
        for travel in [0.0, 5.9, 6.0, -5.9, -6.0] {
            assert_eq!(
                drag_units(travel, false),
                0,
                "{travel} points is not past the slop yet"
            );
        }
    }

    #[test]
    fn units_count_whole_steps_beyond_the_slop() {
        // One step is 12.0 points: the first at 18.0 (slop plus a
        // step), the second at 30.0.
        assert_eq!(drag_units(18.0, false), 1);
        assert_eq!(
            drag_units(17.9, false),
            0,
            "a step is 12.0 points, not 11.9"
        );
        assert_eq!(drag_units(30.0, false), 2);
        assert_eq!(drag_units(102.0, false), 8);
    }

    #[test]
    fn units_carry_the_drags_way() {
        assert_eq!(drag_units(-18.0, false), -1);
        assert_eq!(drag_units(-30.0, false), -2);
    }

    #[test]
    fn fine_mode_costs_six_times_the_points() {
        // With Shift down a step is 36.0 points: the first at 42.0.
        assert_eq!(drag_units(42.0, true), 1);
        assert_eq!(drag_units(41.9, true), 0);
        assert_eq!(drag_units(78.0, true), 2);
        assert_eq!(drag_units(18.0, true), 0, "a coarse step would have fit");
    }

    #[test]
    fn pending_holds_the_anchor_until_it_moves() {
        assert_eq!(drag_pending(5.0, 0, 1.0, 0.0, 10.0), 5.0);
    }

    #[test]
    fn pending_clamps_inside_the_range() {
        assert_eq!(drag_pending(99.0, 5, 1.0, 0.0, 100.0), 100.0);
        assert_eq!(drag_pending(1.0, -5, 1.0, 0.0, 100.0), 0.0);
        // A fraction of a step: 0.05 to the gain, three units up.
        assert!((drag_pending(1.0, 3, 0.05, 0.0, 3.0) - 1.15).abs() < 1e-9);
    }

    #[test]
    fn a_zones_step_is_one_unit() {
        assert_eq!(drag_pending(4.0, -1, 1.0, 0.0, 5.0), 3.0);
        assert_eq!(drag_pending(4.0, 1, 1.0, 0.0, 5.0), 5.0);
        assert_eq!(
            drag_pending(5.0, 1, 1.0, 0.0, 5.0),
            5.0,
            "at the limit it stays"
        );
    }
}
