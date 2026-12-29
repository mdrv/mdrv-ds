//! The on-screen keyboard: a pad-first window that types into whatever
//! window the desktop has in focus. The pad's D-pad walks the focus
//! ring over the keys, Cross (or a pointer's click) presses the key
//! under the ring, and the shortcuts do the rest: L1 turns the page,
//! L2 the case, R1 deletes, Triangle types a space, and R2, Circle and
//! Options close. The right stick never touches the ring — it drags
//! the window itself, so the keyboard can move out of the game's way.
//!
//! The pure core is `mdrv_ds_kit::osk` (pages, case, shortcuts); this
//! module is the window around it: the ring (a [`Nav`] of its own, so
//! the dashboard's never moves behind the keyboard), the sink that
//! injects what a key types with `SendInput`, and the window's move
//! and place. The window never takes the focus (`osk_attrs` pins it
//! off), so the game keeps its keyboard while this one is up.

// The Win32 SDK's own spellings (`KEYBDINPUT`, `MOUSEINPUT`, `INPUT`):
// matching the headers reads better than rustc's casing here.
#![allow(non_snake_case)]
#![allow(clippy::upper_case_acronyms)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use mdrv_ds_kit::nav::{CellSpec, Nav, NavKey};
use mdrv_ds_kit::osk::{Action, Control, Effect, Key, Kind, Layout, Osk, Output};
use nsh_core::desktop::{
    Display, WindowAttributes, WindowFrame, WindowKind, WindowLevel, Workspaces,
};
use nsh_core::element::desktop::window as nsh_window;
use nsh_core::element::desktop::{WindowRef, current_window, displays};
use nsh_core::geometry::{Bounds, Points, Size};
use nsh_core::prelude::*;

use crate::ui::Ui;
use crate::widgets::{Bands, Ctx, colored, keycap, label, themed};
use crate::{CellRef, Cmd, CmdQ};
use nsh_base::theme;

/// The unit a key's `units` counts: the window's width follows from it
/// (eleven units wide, the console layout's row).
const UNIT_W: f32 = 50.0;

/// The gap between keys, between rows, and between the grip and the
/// grid.
const KEY_GAP: f32 = 4.0;

/// The keyboard card's padding.
const OSK_PAD: f32 = 10.0;

/// A row of keys' height, and the grip's.
const KEY_H: f32 = 42.0;
const GRIP_H: f32 = 30.0;

/// The window's size: two pads, the grip, and five rows of eleven
/// units (`osk_size` computes it; the window never resizes).
const OSK_W: f32 = OSK_PAD * 2.0 + 11.0 * UNIT_W + 10.0 * KEY_GAP;
const OSK_H: f32 = OSK_PAD * 2.0 + GRIP_H + KEY_GAP + 5.0 * KEY_H + 4.0 * KEY_GAP;

/// The step a stick nudge drags the window, and how it grows while the
/// same direction keeps coming within [`REPEAT_WINDOW`] (a push held
/// while the stick throws walks the window across the screen).
const MOVE_STEP: f32 = 24.0;
const MOVE_ACCEL: f32 = 12.0;
const MOVE_MAX: f32 = 72.0;
const REPEAT_WINDOW: Duration = Duration::from_millis(200);

/// The gap between the window's bottom and the work area's when it is
/// placed the first time (out of the game's status bars).
const PLACE_MARGIN: f32 = 24.0;

/// Where typed characters and control keys go. The default sink puts
/// them into whatever window the desktop has in focus; an app-internal
/// one (typing into an nsh `input()`) can sit here later without the
/// window knowing.
pub trait Sink {
    /// Type the character.
    fn char(&self, c: char);
    /// Send the control key to the field.
    fn control(&self, c: Control);
}

/// The keyboard's state, owned by the `Ui` behind an `Rc` (the model
/// and the sink are not copied with it). Only the engine's thread
/// touches it, so the cells inside are plain `RefCell`s.
pub struct Keyboard {
    /// Whether the window is up: the `mdrv:keyboard` chord toggles it,
    /// the closers clear it.
    pub open: Signal<bool>,
    /// The pure core: the pages, the case, the shortcuts.
    pub model: RefCell<Osk>,
    /// The key grid's own focus ring, separate from the dashboard's:
    /// while the keyboard owns the keys the dashboard's ring must not
    /// move behind it.
    pub nav: Arc<Nav>,
    /// Beats when the faces change (a page turn, a case flip): the
    /// grid is built again through it, at once — not on the 1 s tick.
    pub faces: Signal<u64>,
    /// The last same-direction stick move: the direction, when, and
    /// how many repeats — the window's drag accelerates on them.
    stick: RefCell<Option<(NavKey, Instant, u32)>>,
    /// The keyboard window's ref, for the stick's moves and the one
    /// time placement (the dashboard's slot is the dashboard only).
    pub win: Arc<OnceLock<WindowRef>>,
    /// Placed once at the bottom-center; afterwards the window keeps
    /// wherever the stick dragged it.
    placed: Cell<bool>,
    /// The app's pipe state, shared so opening and closing reaches the
    /// daemon (`osk-on` / `osk-off`) even from the keyboard's own keys.
    cell: CellRef,
    cmds: CmdQ,
    /// Where the keys type (swap it with [`Keyboard::with_sink`]).
    sink: RefCell<Box<dyn Sink>>,
}

impl Keyboard {
    /// A keyboard over the console layout. `open` starts it up (the
    /// `--keyboard` start); `cell` and `cmds` are the app's shared
    /// pipe state. The default sink injects into the desktop's
    /// focused window.
    // The `Arc`s hold thread-locals (`Nav`'s ring, a `WindowRef`) — the
    // keyboard lives on the engine's one thread, like the `Ui`'s own
    // `Arc`s, and the kit's cell shape asks for them.
    #[allow(clippy::arc_with_non_send_sync)]
    pub(crate) fn new(open: bool, cell: CellRef, cmds: CmdQ) -> Self {
        let kb = Self {
            open: signal(open),
            model: RefCell::new(Osk::new(Arc::new(Layout::console()))),
            nav: Arc::new(Nav::new()),
            faces: signal(0u64),
            stick: RefCell::new(None),
            win: Arc::new(OnceLock::new()),
            placed: Cell::new(false),
            cell,
            cmds,
            sink: RefCell::new(Box::new(SendInputSink)),
        };
        // The pipe thread reads this when it connects (a late connect
        // must hear `osk-on` for a keyboard that started open).
        kb.cell.lock().unwrap().kb_open = open;
        kb
    }

    /// The keyboard typing through `sink` instead of the desktop's
    /// focused window.
    pub fn with_sink(self, sink: Box<dyn Sink>) -> Self {
        *self.sink.borrow_mut() = sink;
        self
    }
}

/// Opens or closes the keyboard: the window follows the signal, the
/// daemon hears `osk-on` / `osk-off`, and closing resets the core (a
/// fresh case next time; the page stays). Every closer — the pad's
/// Hide, the chord's toggle, the platform's own — comes through here,
/// so the daemon hears the change exactly once.
pub(crate) fn set_open(kb: &Keyboard, open: bool) {
    if kb.open.get() == open {
        return;
    }
    kb.open.set(open);
    if open {
        // The faces follow the fresh state (the window's content is
        // built again on every show, but a swap while it is up — the
        // chord opening it over the legend, say — must beat too).
        kb.faces.set(kb.faces.get() + 1);
    } else {
        kb.model.borrow_mut().reset();
    }
    kb.cell.lock().unwrap().kb_open = open;
    kb.cmds.lock().unwrap().push_back(if open {
        Cmd::Osk(true)
    } else {
        Cmd::Osk(false)
    });
}

/// The keyboard's whole key handling. While its window is up the
/// keyboard owns every key of the pad (see `Ui::key`), and the
/// dashboard does not scroll and its ring does not move.
pub fn key(kb: &Keyboard, k: NavKey) {
    // The stick drags the window and nothing else: no ring move, no
    // shortcut, no hide.
    if matches!(
        k,
        NavKey::ScrollUp | NavKey::ScrollDown | NavKey::ScrollLeft | NavKey::ScrollRight
    ) {
        move_window(kb, k);
        return;
    }
    // The shortcuts that are not the ring's keys: L1 the page, L2 the
    // case, R1 delete, Triangle space, R2 / Circle / Options close.
    if let Some(effect) = kb.model.borrow_mut().shortcut(k) {
        deliver(kb, effect);
        return;
    }
    if matches!(k, NavKey::L1 | NavKey::L2) {
        // A shortcut that only changed the keyboard: the faces follow
        // at once (what `press_key` does for its own two).
        kb.faces.set(kb.faces.get() + 1);
        return;
    }
    // The rest goes to the ring: it moves, and Cross runs the key
    // under it (Done hides; the run delivers through `press_key`).
    // L3 brings the ring home to the first key.
    //
    // First the ring is kept on a cell that exists: a page turn
    // changes how many a band has, and the grid was built again since
    // the last key (the clamp is what `sync` is for, and from here it
    // writes outside a run, not inside the build).
    kb.nav.sync();
    kb.nav.handle(k);
}

/// An effect of the core goes to the sink; Hide closes the window.
fn deliver(kb: &Keyboard, effect: Effect) {
    match effect {
        Effect::Char(c) => kb.sink.borrow().char(c),
        Effect::Control(c) => kb.sink.borrow().control(c),
        Effect::Hide => set_open(kb, false),
    }
}

/// What Cross (or a pointer's click) does on a key: the core answers
/// with the effect to deliver, and an action key beats the faces (a
/// page turn and the case change what every label shows).
fn press_key(kb: &Keyboard, output: Output) {
    let effect = kb.model.borrow_mut().press(output);
    if matches!(output, Output::Action(_)) {
        kb.faces.set(kb.faces.get() + 1);
    }
    if let Some(effect) = effect {
        deliver(kb, effect);
    }
}

/// The stick's drag: the window steps the way the stick pushes,
/// accelerating while the same direction keeps coming, and never
/// leaves the work area of the display its middle is on.
fn move_window(kb: &Keyboard, k: NavKey) {
    let Some(w) = kb.win.get() else {
        return;
    };
    let Some(state) = w.state() else {
        return;
    };
    let bounds = state.bounds;
    let now = Instant::now();
    // Same direction inside the window: one more repeat, a longer
    // step; anything else starts the walk over.
    let repeats = match *kb.stick.borrow() {
        Some((dir, at, n)) if dir == k && now.duration_since(at) <= REPEAT_WINDOW => n + 1,
        _ => 0,
    };
    *kb.stick.borrow_mut() = Some((k, now, repeats));
    let step = move_step(repeats);
    let (dx, dy) = match k {
        NavKey::ScrollLeft => (-step, 0.0),
        NavKey::ScrollRight => (step, 0.0),
        NavKey::ScrollUp => (0.0, -step),
        NavKey::ScrollDown => (0.0, step),
        _ => return,
    };
    let mut x = bounds.origin.x.0 + dx;
    let mut y = bounds.origin.y.0 + dy;
    // The work area of the display the middle sits on (the primary's
    // when it hangs between two); without a display, the window moves
    // free.
    let all = displays();
    let center = bounds.center();
    if let Some(area) = all
        .iter()
        .find(|d| d.bounds.contains(&center))
        .or_else(|| all.iter().find(|d| d.primary))
        .map(work_area)
    {
        x = clamped_axis(x, bounds.size.width.0, area.origin.x.0, area.right().0);
        y = clamped_axis(y, bounds.size.height.0, area.origin.y.0, area.bottom().0);
    }
    w.set_bounds(WindowFrame {
        x: Some(Points(x)),
        y: Some(Points(y)),
        ..WindowFrame::default()
    });
}

/// The step of a drag after `repeats` same-direction nudges: the base
/// step, plus [`MOVE_ACCEL`] a repeat, capped at [`MOVE_MAX`].
fn move_step(repeats: u32) -> f32 {
    (MOVE_STEP + repeats as f32 * MOVE_ACCEL).min(MOVE_MAX)
}

/// Where `x` may land on an axis whose work area is `[lo, hi]` for a
/// window `w` wide: inside it, or where it was when the window is
/// wider than the area (there is no inside).
fn clamped_axis(x: f32, w: f32, lo: f32, hi: f32) -> f32 {
    let max = hi - w;
    if max >= lo { x.clamp(lo, max) } else { x }
}

/// A display's work area (the taskbar keeps its strip back); its whole
/// bounds when the platform reports none.
fn work_area(d: &Display) -> Bounds<Points> {
    if d.visible_bounds.size.width.0 > 0.0 && d.visible_bounds.size.height.0 > 0.0 {
        d.visible_bounds
    } else {
        d.bounds
    }
}

/// The one-time place: centered on the primary display's work area, a
/// step above its bottom edge — under the game's hands, like a
/// console's keyboard. Afterwards the window keeps wherever the stick
/// dragged it.
fn place_first(kb: &Keyboard) {
    if kb.placed.get() {
        return;
    }
    kb.placed.set(true);
    let Some(w) = kb.win.get() else {
        return;
    };
    let all = displays();
    let Some(d) = all.iter().find(|d| d.primary) else {
        return;
    };
    let area = work_area(d);
    w.set_bounds(WindowFrame {
        x: Some(Points(area.origin.x.0 + (area.size.width.0 - OSK_W) / 2.0)),
        y: Some(Points(area.bottom().0 - PLACE_MARGIN - OSK_H)),
        ..WindowFrame::default()
    });
}

/// The keyboard window, beside the dashboard and the legend in the
/// app's root. It opens while `kb.open` holds; its content is built
/// again on every show, so each open places it only the first time and
/// the grid reads the fresh page.
pub(crate) fn window(ui: &Ui) -> impl IntoElement {
    let kb = ui.kb.clone();
    nsh_window()
        .id("osk")
        .kind(WindowKind::Popup)
        .default_size(Size {
            width: Points(OSK_W),
            height: Points(OSK_H),
        })
        .title("mdrv-ds keyboard")
        .open(kb.open)
        .attributes(osk_attrs())
        .on_open_change({
            let kb = kb.clone();
            move |e| {
                // The app's own closers go through `set_open` (which
                // sets this signal); only the platform closing it on
                // its own lands here. Same shape as the legend's.
                if !e.open {
                    log::warn!("osk: closed by the platform ({:?})", e.reason);
                    set_open(&kb, false);
                }
            }
        })
        .content({
            let kb = kb.clone();
            move || {
                // The window's ref, for the stick's moves and the
                // placement (the slot fills once; the dashboard's
                // content has the same shape).
                let _ = kb.win.set(current_window());
                place_first(&kb);
                osk_surface(kb.clone())
            }
        })
}

/// The keyboard window's attributes, over the `Popup` defaults. The
/// same pins as the legend's — the window never activates or takes the
/// focus (the game keeps its keyboard while this one types for it) —
/// and the level: `Floating` is topmost on Windows (the platform maps
/// it to `HWND_TOPMOST`, as for the legend), which is what the
/// keyboard needs over a game; `ScreenSaver` is topmost everywhere but
/// needs an explicit level grant a Rust app cannot opt into.
fn osk_attrs() -> WindowAttributes {
    // Field by field (the legend's pattern): the type is
    // `#[non_exhaustive]`, so a struct expression is refused.
    let mut attrs = WindowAttributes::default();
    attrs.title = Some("mdrv-ds keyboard".into());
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

/// The keyboard's surface: built again whenever the faces beat (a page
/// turn, a case flip relabels every key at once; the bands register
/// anew each build, as a screen's do).
fn osk_surface(kb: Rc<Keyboard>) -> impl IntoElement {
    dynamic(move || {
        kb.nav.reset_row_refs();
        keyboard_card(kb.clone()).into_element()
    })
}

/// The card: the grip, then the page's five rows, every key a cell of
/// the keyboard's own ring.
fn keyboard_card(kb: Rc<Keyboard>) -> View {
    // One borrow for the whole read: the rows on show, and whether the
    // shift key shows its latch.
    let rows = kb.model.borrow().rows().to_vec();
    let upper = kb.model.borrow().uppercase();
    let mut bands = Bands::new(0);
    let mut card = view()
        .w_full()
        .h_full()
        .flex_col()
        .p(px(OSK_PAD))
        .gap(px(KEY_GAP))
        .bg(crate::card_bg())
        .border_1()
        .border_color(themed(|t| t.border))
        .focusable(false);
    card = card.child(grip());
    for row in rows.iter() {
        // Each row is a band of the keyboard's own ring, opened here
        // (the keys add their cells to it).
        let band = bands.band();
        let mut line = view().flex_none().h(px(KEY_H)).flex_row().gap(px(KEY_GAP));
        for key in row {
            line = line.child(key_cell(&kb, upper, &mut bands, band, key));
        }
        card = card.child(line);
    }
    kb.nav.set_screen_bands(0, bands.take(), 1);
    card
}

/// The grip: the window's drag region, with the pad's keys spelled out
/// so a first session needs no manual.
fn grip() -> View {
    view()
        .flex_none()
        .h(px(GRIP_H))
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .px(px(4.0))
        .rounded(px(7.0))
        .cursor(Cursor::Grab)
        .window_drag(true)
        .child(label("mdrv-ds keyboard", 11.0, false))
        .child(hint("RS", "move"))
        .child(hint("L1", "page"))
        .child(hint("L2", "shift"))
        .child(hint("R1", "\u{232b}"))
        .child(hint("\u{25cb}", "close"))
}

/// One hint of the grip: the pad's key in a keycap, what it does
/// beside it.
fn hint(key: &'static str, what: &'static str) -> View {
    view()
        .flex_none()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .child(keycap(key))
        .child(label(what, 11.0, true))
}

/// One key of the row: a cell of the ring, or the nothing a spacer is
/// (it fills the row's width, takes no stop of the ring and shows
/// nothing).
fn key_cell(kb: &Rc<Keyboard>, upper: bool, bands: &mut Bands, band: usize, key: &Key) -> View {
    let width = px(key.units * UNIT_W);
    if key.output == Output::None {
        return view().flex_none().w(width).h(px(KEY_H));
    }
    let ctx = Ctx::new(&kb.nav, bands, band, key_spec(kb, key));
    keycap_face(kb, upper, &ctx, key, key.units * UNIT_W)
}

/// What Cross does on the key: press it (the run of a cell answers to
/// the ring, the same way a screen's controls do).
// The kit's cell runs are `Arc<dyn Fn()>` — same shape as every
// screen's, and just as single-threaded.
#[allow(clippy::arc_with_non_send_sync)]
fn key_spec(kb: &Rc<Keyboard>, key: &Key) -> CellSpec {
    let kb = kb.clone();
    let output = key.output;
    CellSpec::pressable(key_help(key), Arc::new(move || press_key(&kb, output)))
}

/// The key's line for a help panel, should the keyboard ever grow one.
fn key_help(key: &Key) -> String {
    match key.output {
        Output::Char(c) => format!("types {c}"),
        Output::Control(c) => format!("sends {}", c.label()),
        Output::Action(Action::Uppercase) => "the letters' other case".to_owned(),
        Output::Action(Action::Page(_)) => "the other page".to_owned(),
        Output::Action(Action::Hide) => "closes the keyboard".to_owned(),
        Output::None => "a spacer".to_owned(),
    }
}

/// The key's face: the kit's keycap shape at the key's width — plain
/// keys as cards, action keys tinted, the shift key stronger while its
/// latch holds, the ring's key lifted.
fn keycap_face(kb: &Rc<Keyboard>, upper: bool, ctx: &Ctx, key: &Key, width: f32) -> View {
    let nav = kb.nav.clone();
    let path = ctx.path;
    let focused = ctx.focused();
    let tinted = key.kind == Kind::Action;
    let latched = upper && matches!(key.output, Output::Action(Action::Uppercase));
    let press = {
        let kb = kb.clone();
        let nav = nav.clone();
        let output = key.output;
        move || {
            // A pointer press: the ring comes here first, then the key
            // runs (the kit's `Ctx::press` shape).
            nav.focus_on(path);
            press_key(&kb, output);
        }
    };
    let enter = {
        let nav = nav.clone();
        move |_: &MouseEvent| nav.hover(path, false)
    };
    let leave = {
        let nav = nav.clone();
        move |_: &MouseEvent| nav.unhover(path)
    };
    let bg = {
        let focused = focused.clone();
        move || {
            if focused() {
                // The kit's focus ground (`widgets::focus_bg` is
                // kit-private): a step lighter than a card, so the
                // ring's key reads lifted.
                let s = theme().secondary;
                AdaptiveColor::new(s.light.lighten(0.04), s.dark.lighten(0.06))
            } else if nav.hovered(path, false) {
                crate::hover_bg()
            } else if latched {
                theme().primary.opacity(0.28)
            } else if tinted {
                theme().primary.opacity(0.14)
            } else {
                crate::card_bg()
            }
        }
    };
    let border = {
        let focused = focused.clone();
        move || {
            if focused() {
                theme().ring
            } else {
                crate::card_border()
            }
        }
    };
    view()
        .flex_none()
        .w(px(width))
        .h(px(KEY_H))
        .flex_row()
        .items_center()
        .justify_center()
        .rounded(px(7.0))
        .border_1()
        .border_color(border)
        .bg(bg)
        .transition_colors()
        .cursor(Cursor::Pointer)
        .on_mouse_enter(enter)
        .on_mouse_leave(leave)
        .on_press(press)
        .focusable(false)
        .child(face(upper, key))
}

/// What the key shows: a character its case (letters go upper while
/// the latch holds), the rest its label from the layout.
fn face(upper: bool, key: &Key) -> AnyElement {
    match key.output {
        Output::Char(c) => {
            let shown = if upper {
                c.to_uppercase().next().unwrap_or(c)
            } else {
                c
            };
            colored(
                SharedString::from(shown.to_string()),
                14.0,
                themed(|t| t.foreground),
            )
            .into_element()
        }
        _ => label(SharedString::from(key.label.clone()), 11.0, false).into_element(),
    }
}

// --------------------------------------------------------- Win32 sink

/// The keys a [`Control`] maps to: the virtual-key codes a field's
/// window understands (SendInput's `VK_*`).
fn control_vk(c: Control) -> u16 {
    match c {
        Control::Backspace => 0x08,
        Control::Tab => 0x09,
        Control::Enter => 0x0D,
        Control::Escape => 0x1B,
        Control::Home => 0x24,
        Control::End => 0x23,
        Control::Left => 0x25,
        Control::Up => 0x26,
        Control::Right => 0x27,
        Control::Down => 0x28,
        Control::Delete => 0x2E,
    }
}

const INPUT_KEYBOARD: u32 = 1;
const KEYEVENTF_KEYUP: u32 = 0x0002;
const KEYEVENTF_UNICODE: u32 = 0x0004;

/// The stroke SendInput types: a virtual key with its scan counter,
/// or a UTF-16 unit for the Unicode path.
#[repr(C)]
#[derive(Clone, Copy)]
struct KEYBDINPUT {
    wVk: u16,
    wScan: u16,
    dwFlags: u32,
    time: u32,
    dwExtraInfo: usize,
}

/// The union's largest member: `INPUT` must be its real size for
/// `SendInput`'s `cbInput`.
#[repr(C)]
#[derive(Clone, Copy)]
struct MOUSEINPUT {
    dx: i32,
    dy: i32,
    mouseData: u32,
    dwFlags: u32,
    time: u32,
    dwExtraInfo: usize,
}

#[repr(C)]
union INPUT_UNION {
    mi: MOUSEINPUT,
    ki: KEYBDINPUT,
}

#[repr(C)]
struct INPUT {
    type_: u32,
    u: INPUT_UNION,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn SendInput(inputs: u32, pInputs: *const INPUT, cbInput: i32) -> u32;
}

/// The default sink: the characters and control keys go to whatever
/// window the desktop has in focus — the game's chat, a launcher —
/// while the keyboard's own window never takes the focus.
struct SendInputSink;

impl Sink for SendInputSink {
    fn char(&self, c: char) {
        // UTF-16 units: a non-BMP character is a surrogate pair, and
        // each unit goes down+up on its own (the field joins them).
        let mut units = [0u16; 2];
        for unit in c.encode_utf16(&mut units) {
            send([
                keyboard_input(0, *unit, KEYEVENTF_UNICODE),
                keyboard_input(0, *unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP),
            ]);
        }
    }

    fn control(&self, c: Control) {
        let vk = control_vk(c);
        send([
            keyboard_input(vk, 0, 0),
            keyboard_input(vk, 0, KEYEVENTF_KEYUP),
        ]);
    }
}

/// One key stroke of the keyboard's kind: a virtual key, or a UTF-16
/// unit under `KEYEVENTF_UNICODE`.
fn keyboard_input(vk: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        type_: INPUT_KEYBOARD,
        u: INPUT_UNION {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// The halves of one stroke in a single call: the field cannot see the
/// down of one key between the down and up of another.
fn send(inputs: [INPUT; 2]) {
    // SAFETY: `inputs` outlives the call, and `cbInput` is the size of
    // one element, as SendInput expects.
    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        )
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_control_maps_to_its_virtual_key() {
        assert_eq!(control_vk(Control::Backspace), 0x08);
        assert_eq!(control_vk(Control::Tab), 0x09);
        assert_eq!(control_vk(Control::Enter), 0x0D);
        assert_eq!(control_vk(Control::Escape), 0x1B);
        assert_eq!(control_vk(Control::Home), 0x24);
        assert_eq!(control_vk(Control::Left), 0x25);
        assert_eq!(control_vk(Control::Up), 0x26);
        assert_eq!(control_vk(Control::Right), 0x27);
        assert_eq!(control_vk(Control::Down), 0x28);
        assert_eq!(control_vk(Control::Delete), 0x2E);
    }

    #[test]
    fn the_stick_step_grows_with_repeats_to_the_cap() {
        assert_eq!(move_step(0), MOVE_STEP);
        assert_eq!(move_step(1), MOVE_STEP + MOVE_ACCEL);
        assert_eq!(move_step(4), MOVE_MAX);
        assert_eq!(move_step(40), MOVE_MAX, "the cap holds");
    }

    #[test]
    fn a_step_stays_inside_the_work_area() {
        // A 1080-wide area, a 614-wide window: [0, 466].
        assert_eq!(clamped_axis(-50.0, 614.0, 0.0, 1080.0), 0.0);
        assert_eq!(clamped_axis(2_000.0, 614.0, 0.0, 1080.0), 466.0);
        assert_eq!(clamped_axis(300.0, 614.0, 0.0, 1080.0), 300.0);
        // A window wider than the area is left where it is.
        assert_eq!(clamped_axis(5.0, 1_500.0, 0.0, 1_000.0), 5.0);
    }
}
