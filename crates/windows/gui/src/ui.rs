//! What the screens share: the daemon's status, the way to it, and the
//! bridge from the pad. The daemon reads P1 and posts its keys as `nav`
//! events (`dashnav.rs`); the tick here drains them onto the navigation,
//! so a DualSense, a DualShock 4 and the keyboard drive the same path.
//!
//! Signals belong to the engine's thread. The pipe thread and the workers
//! a control starts post into the cell (plain data behind a mutex) and
//! the tick carries it from there.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use nsh_core::element::desktop::WindowRef;
use nsh_core::keymap::When;
use nsh_core::prelude::*;

use crate::nav::{Handled, Nav, NavKey, Sheet, SheetData, Tab};
use crate::{
    CellRef, Cmd, CmdQ, LegendMsg, Status, edit_and_reload, read_capture_toast_opacity,
    read_capture_toast_pos, read_chords, read_ps_mode,
};

/// How long a notice stands in for the footer's hints before the hints
/// come back, in seconds (a new notice restarts it).
pub const NOTICE_FRESH: f32 = 2.5;

/// What only the config file says (the daemon's status does not carry
/// it). A control that steps reads the value it shows from here and
/// [`Ui::edit`] reads the file again, so a step never computes from a
/// value the daemon has not reported back yet. The defaults are the
/// daemon's (`mdrv_ds::config`).
#[derive(Debug, Clone, PartialEq)]
pub struct Knobs {
    pub touch_mode: String,
    pub touch_sens: f64,
    pub tap_ms: u64,
    pub long_ms: u64,
    pub margin: u64,
    pub focus_guard: bool,
    pub ps_mode: String,
    /// L2 / R2 chord threshold, percent.
    pub threshold: u8,
    pub usb_route: String,
    pub usb_curve: String,
    pub usb_volume: u64,
    pub bt_route: String,
    pub bt_volume: u64,
    pub bt_curve: String,
    pub bt_audio: bool,
    pub bt_forward: bool,
    pub bt_no_mic: bool,
    pub bt_haptics: bool,
    pub bt_gain: f64,
    pub toast_opacity: u8,
    pub toast_pos: String,
    /// Circle selects and Cross goes back (PlayStation style, the default).
    pub circle_confirm: bool,
    /// State-change popup preferences (`[notify]`).
    pub notify_enabled: bool,
    pub notify_mouse: bool,
    pub notify_pin: bool,
    pub notify_launcher: bool,
    pub notify_dante: bool,
    pub notify_pad_connect: bool,
    pub notify_pad_disconnect: bool,
    pub notify_pad_battery: bool,
    pub notify_battery_low: u8,
    pub notify_hold_ms: u64,
}

impl Default for Knobs {
    fn default() -> Self {
        Self {
            touch_mode: "relative".to_owned(),
            touch_sens: 1.5,
            tap_ms: 200,
            long_ms: 450,
            margin: 24,
            focus_guard: true,
            ps_mode: "pass".to_owned(),
            threshold: 25,
            usb_route: "auto".to_owned(),
            usb_curve: "perceptual".to_owned(),
            usb_volume: 100,
            bt_route: "auto".to_owned(),
            bt_volume: 100,
            bt_curve: "perceptual".to_owned(),
            bt_audio: false,
            bt_forward: false,
            bt_no_mic: true,
            bt_haptics: true,
            bt_gain: 1.0,
            toast_opacity: 50,
            toast_pos: "top-left".to_owned(),
            circle_confirm: true,
            notify_enabled: true,
            notify_mouse: true,
            notify_pin: true,
            notify_launcher: true,
            notify_dante: true,
            notify_pad_connect: true,
            notify_pad_disconnect: true,
            notify_pad_battery: true,
            notify_battery_low: 20,
            notify_hold_ms: 2400,
        }
    }
}

/// The knobs of a config file; one it cannot read shows the defaults.
pub fn read_knobs(src: Option<&str>) -> Knobs {
    let mut k = Knobs::default();
    let Some(src) = src else {
        return k;
    };
    let Ok(doc) = src.parse::<toml::Value>() else {
        return k;
    };
    let num = |section: &str, key: &str| -> Option<f64> {
        let v = doc.get(section).and_then(|s| s.get(key))?;
        v.as_float().or_else(|| v.as_integer().map(|i| i as f64))
    };
    let text = |section: &str, key: &str| {
        doc.get(section)
            .and_then(|s| s.get(key))
            .and_then(|v| v.as_str())
            .map(str::to_owned)
    };
    let flag = |section: &str, key: &str| {
        doc.get(section)
            .and_then(|s| s.get(key))
            .and_then(|v| v.as_bool())
    };
    k.touch_mode = text("daemon", "touch_mode").unwrap_or(k.touch_mode);
    k.touch_sens = num("daemon", "touch_sens").unwrap_or(k.touch_sens);
    k.tap_ms = num("daemon", "tap_ms").unwrap_or(k.tap_ms as f64) as u64;
    k.long_ms = num("daemon", "long_ms").unwrap_or(k.long_ms as f64) as u64;
    k.margin = num("daemon", "margin").unwrap_or(k.margin as f64) as u64;
    k.focus_guard = flag("daemon", "focus_guard").unwrap_or(k.focus_guard);
    k.ps_mode = read_ps_mode(src);
    k.threshold = num("chords", "trigger_threshold")
        .map(|f| f as u8)
        .unwrap_or(k.threshold);
    k.usb_route = text("usb", "route").unwrap_or(k.usb_route);
    k.usb_curve = text("usb", "curve").unwrap_or(k.usb_curve);
    k.usb_volume = num("usb", "volume").unwrap_or(k.usb_volume as f64) as u64;
    k.bt_route = text("bt", "route").unwrap_or(k.bt_route);
    k.bt_volume = num("bt", "volume").unwrap_or(k.bt_volume as f64) as u64;
    k.bt_curve = text("bt", "curve").unwrap_or(k.bt_curve);
    k.bt_audio = flag("bt", "audio").unwrap_or(k.bt_audio);
    k.bt_forward = flag("bt", "forward").unwrap_or(k.bt_forward);
    k.bt_no_mic = flag("bt", "no_mic").unwrap_or(k.bt_no_mic);
    k.bt_haptics = flag("bt", "haptics").unwrap_or(k.bt_haptics);
    k.bt_gain = num("bt", "haptic_gain").unwrap_or(k.bt_gain);
    k.toast_opacity = read_capture_toast_opacity(src);
    k.toast_pos = read_capture_toast_pos(src);
    k.circle_confirm = flag("gui", "circle_confirm").unwrap_or(k.circle_confirm);
    k.notify_enabled = flag("notify", "enabled").unwrap_or(k.notify_enabled);
    k.notify_mouse = flag("notify", "mouse").unwrap_or(k.notify_mouse);
    k.notify_pin = flag("notify", "pin").unwrap_or(k.notify_pin);
    k.notify_launcher = flag("notify", "launcher").unwrap_or(k.notify_launcher);
    k.notify_dante = flag("notify", "dante").unwrap_or(k.notify_dante);
    k.notify_pad_connect = flag("notify", "pad_connect").unwrap_or(k.notify_pad_connect);
    k.notify_pad_disconnect = flag("notify", "pad_disconnect").unwrap_or(k.notify_pad_disconnect);
    k.notify_pad_battery = flag("notify", "pad_battery").unwrap_or(k.notify_pad_battery);
    k.notify_battery_low = num("notify", "battery_low")
        .map(|v| (v as i64).clamp(1, 100) as u8)
        .unwrap_or(k.notify_battery_low);
    k.notify_hold_ms = num("notify", "hold_ms")
        .map(|v| (v as i64).clamp(600, 10_000) as u64)
        .unwrap_or(k.notify_hold_ms);
    k
}

/// A pad button as the dashboard's Confirm / Circle (back). With the
/// PlayStation layout (`circle_confirm`) Circle selects and Cross goes
/// back, so the two swap; everything else passes through.
pub fn pad_key(k: NavKey, circle_confirm: bool) -> NavKey {
    if !circle_confirm {
        return k;
    }
    match k {
        NavKey::Confirm => NavKey::Circle,
        NavKey::Circle => NavKey::Confirm,
        other => other,
    }
}

/// The state every screen reads and the ways back to the daemon.
#[derive(Clone)]
pub(crate) struct Ui {
    pub nav: Arc<Nav>,
    pub status: Signal<Status>,
    pub logtail: Signal<String>,
    pub connected: Signal<bool>,
    /// What the last reload did ("reloaded: nothing changed", "applied:
    /// ...", "restart the daemon for: ...").
    pub reload_msg: Signal<String>,
    /// What the last control did, or why it did nothing. The footer
    /// shows it in the hints row's place while it is fresh, then the
    /// hints come back on their own.
    pub notice: Signal<String>,
    /// When `notice` was last set; the footer compares it with
    /// [`NOTICE_FRESH`].
    pub notice_at: Cell<Option<Instant>>,
    /// Bumped once a second by the engine's 1 s sync, so the footer
    /// remakes its hints row and a stale notice leaves without user
    /// input.
    pub note_beat: Signal<u64>,
    /// PS + button bindings, as `[chords]` lists them.
    pub chords: Signal<Vec<(String, String)>>,
    /// The config file's knobs, read once a second and after every write.
    pub knobs: Signal<Knobs>,
    /// The theme the dashboard follows: 0 system, 1 light, 2 dark.
    pub theme_mode: Signal<u8>,
    /// Which pads there are. A screen that lists them is built again
    /// when this changes, and only then (a battery tick is not a change).
    pub pads_sig: Signal<String>,
    /// Whether the daemon answers per-pad commands (its `caps` says so).
    pub pad_cmds: Signal<bool>,
    /// The pad whose Disconnect chip is armed for a second press; it
    /// reverts after five seconds (`disarm_at`).
    pub disarm_pad: Signal<String>,
    pub disarm_at: Arc<Mutex<Option<Instant>>>,
    /// The commands waiting for the pipe thread.
    pub cmds: CmdQ,
    /// What the pipe thread last posted.
    pub cell: CellRef,
    /// The dashboard window, once it is built.
    pub win: Arc<OnceLock<WindowRef>>,
    /// The chord legend's card (see `legend.rs`): what the `mdrv:legend`
    /// chord shows, and when it was shown (`legend_seen` counts the
    /// shows, `legend_at` stamps the one the card carries — the safety
    /// timer's road).
    pub legend_rows: Signal<Vec<(SharedString, SharedString)>>,
    pub legend_hold_ms: Signal<u32>,
    pub legend_open: Signal<bool>,
    pub legend_seen: Cell<u64>,
    pub legend_at: Cell<Option<Instant>>,
    /// The on-screen keyboard (see `osk.rs`): its window's open signal,
    /// its core, and its own focus ring, behind an `Rc` — the model and
    /// the sink are not copied with the `Ui`.
    pub kb: Rc<crate::osk::Keyboard>,
    /// The text field of the panel that takes typing.
    pub value_input: ElementRef,
    /// The page's scroller (`screens::scroll_page` builds around
    /// it): the wheel scrolls it natively, the right stick through
    /// [`Ui::key`], and the ring's moves reveal themselves in it.
    pub scroller: ElementRef,
    /// Where the scroller stands and how tall its content and its
    /// window are (`on_scroll`'s report, in points): the stick steps
    /// from these.
    pub scroll_offset: Cell<f32>,
    pub scroll_content: Cell<f32>,
    pub scroll_viewport: Cell<f32>,
    /// The `(tab, page, band)` the ring last revealed its row for,
    /// so a key that moved nothing reveals nothing.
    pub revealed: Cell<(usize, usize, usize)>,
}

/// The pads of a status by who they are (not how they are).
pub fn pads_sig(s: &Status) -> String {
    let mut sig = format!("{};", s.pad);
    for p in &s.pads {
        sig.push_str(&p.identity);
        sig.push('|');
        sig.push_str(&p.model);
        sig.push('|');
        sig.push_str(&p.transport);
        sig.push('|');
        sig.push_str(&p.p1.to_string());
        sig.push('|');
        sig.push_str(&p.name);
        sig.push('|');
        sig.push_str(&p.color);
        sig.push('|');
        sig.push_str(&p.ignored.to_string());
        sig.push('|');
        sig.push_str(&p.identifying.to_string());
        sig.push('|');
        sig.push_str(&p.brightness.map(|v| v.to_string()).unwrap_or_default());
        sig.push('|');
        sig.push_str(&p.pattern.map(|v| v.to_string()).unwrap_or_default());
        sig.push(';');
    }
    sig.push_str(&s.ignored_pads.join(","));
    sig
}

impl Ui {
    /// The pads in player order. An older daemon reports one pad without
    /// a list: that one is shown the same way.
    pub fn pads(&self) -> Vec<crate::PadSnapshot> {
        let s = self.status.get();
        if !s.pads.is_empty() {
            return s.pads;
        }
        if !s.pad {
            return Vec::new();
        }
        vec![crate::PadSnapshot {
            identity: String::new(),
            model: s.model.clone(),
            transport: s.transport.clone(),
            battery: s.battery,
            charging: s.charging.clone(),
            color: String::new(),
            name: String::new(),
            p1: true,
            ignored: false,
            identifying: false,
            brightness: None,
            pattern: None,
        }]
    }

    fn config_src() -> Option<String> {
        crate::config_path().and_then(|p| std::fs::read_to_string(p).ok())
    }

    /// Reads the config file's knobs again (after a write, and once a
    /// second for writes made elsewhere). An equal value notifies no one.
    pub fn refresh_knobs(&self) {
        self.knobs.set(read_knobs(Self::config_src().as_deref()));
    }

    /// The same for the chord bindings.
    pub fn refresh_chords(&self) {
        let chords = Self::config_src()
            .map(|src| read_chords(&src))
            .unwrap_or_default();
        self.chords.set(chords);
    }

    /// Shows a control's answer in the footer ("" is silence).
    pub fn report(&self, msg: String) {
        if !msg.is_empty() {
            self.say(msg);
        }
    }

    /// Writes a config key and asks the daemon to reload it. What went
    /// wrong, if anything, shows in the footer.
    pub fn edit(&self, section: &str, key: &str, value: &str) {
        let msg = edit_and_reload(section, key, value, &self.cmds);
        self.report(msg);
        self.refresh_knobs();
    }

    /// Arms the Disconnect chip of `id` for a second press; any other
    /// pad's chip is disarmed.
    pub fn arm_disconnect(&self, id: &str) {
        self.disarm_pad.set(id.to_owned());
        *self.disarm_at.lock().unwrap() = Some(Instant::now());
    }

    /// Leaves the Disconnect chip as it was.
    pub fn disarm_disconnect(&self) {
        if !self.disarm_pad.get().is_empty() {
            self.disarm_pad.set(String::new());
        }
        *self.disarm_at.lock().unwrap() = None;
    }

    /// Shows a line in the footer, standing in for the hints while it
    /// is fresh (from the engine's thread).
    pub fn say(&self, msg: impl Into<String>) {
        let msg = msg.into();
        log::warn!("gui: {msg}");
        self.notice.set(msg);
        self.notice_at.set(Some(Instant::now()));
    }

    /// A key of the pad: it moves the ring, and what that asks for beyond
    /// the navigation is done here.
    pub fn key(&self, k: NavKey) {
        // The keyboard owns every key while its window is up: the
        // dashboard does not scroll and its ring does not move behind
        // it (the stick drags the keyboard's window there, the ring
        // walks its keys).
        if self.kb.open.get() {
            crate::osk::key(&self.kb, k);
            return;
        }
        // The right stick scrolls the page and nothing else: no ring
        // move, no hide, no menu (the daemon posts `su` / `sd`). It
        // steps from where the wheel left the scroller (`on_scroll`
        // in `screens::scroll_page` keeps the app's copy).
        if let NavKey::ScrollUp | NavKey::ScrollDown = k {
            let max = (self.scroll_content.get() - self.scroll_viewport.get()).max(0.0);
            let step = if k == NavKey::ScrollUp { -64.0 } else { 64.0 };
            let target = (self.scroll_offset.get() + step).clamp(0.0, max);
            self.scroller
                .scroll_to(Point::new(Points(0.0), Points(target)), false);
            return;
        }
        let was = (self.nav.tab().get(), self.nav.page().get());
        let handled = self.nav.handle(k);
        let tab = self.nav.tab().get();
        let page = self.nav.page().get();
        // A page turn or a tab switch lands on fresh content: from
        // its top.
        if (tab, page) != was {
            self.scroller
                .scroll_to(Point::new(Points(0.0), Points(0.0)), false);
        }
        // The ring moved to another band: bring its row into view
        // (the band's first row speaks for them; right after a page
        // turn the screen is not built yet and the reveal does
        // nothing — the page stands at its top anyway).
        let band = self.nav.path().get().band;
        let seen = (
            Tab::ALL.iter().position(|t| *t == tab).unwrap_or(0),
            page,
            band,
        );
        if self.revealed.get() != seen {
            self.revealed.set(seen);
            if let Some(r) = self.nav.row_ref(band) {
                r.reveal(
                    RevealOptions::default()
                        .vertical(ScrollAlignment::Nearest)
                        .animated(false),
                );
            }
        }
        match handled {
            Handled::Hide => self.hide(),
            Handled::Shot => self.cmds.lock().unwrap().push_back(Cmd::Shot),
            Handled::Menu => self.nav.open(SheetData::Menu),
            Handled::Help => self.help(),
            Handled::Yes | Handled::No => {}
        }
    }

    /// The help panel: the focused control, the screen, then the keys.
    pub fn help(&self) {
        let focused = self.nav.cell().map(|c| c.help).unwrap_or_default();
        let item = self.nav.detail().get();
        let mut lines = Vec::new();
        if let Some(item) = item {
            lines.push(format!("Item: {item}"));
        }
        if !focused.is_empty() {
            lines.push(format!("Focused: {focused}"));
        }
        lines.push(crate::screens::tab_help(self.nav.tab().get()).to_owned());
        lines.push(
            "L1 / R1 change the screen. Up / Down move the ring. Left / Right move \
             inside the row, or adjust the control it is on. L2 / R2 turn the page, or \
             adjust by five. L3 returns to the top."
                .to_owned(),
        );
        lines.push(
            if self.knobs.get().circle_confirm {
                "Circle selects. Cross goes back, then hides the window. Options opens the \
                 menu. Share takes a screenshot. Triangle opens this help."
            } else {
                "Cross selects. Circle goes back, then hides the window. Options opens the \
                 menu. Share takes a screenshot. Triangle opens this help."
            }
            .to_owned(),
        );
        lines.push(
            "Keyboard: the arrows, Enter, Esc, Tab and Shift+Tab (L1 / R1), [ and ] (L2 / R2), \
             Home (L3), M (menu), F1 (help), F12 (a screenshot)."
                .to_owned(),
        );
        lines.push(
            "PS + a button is a chord the game gets (set under Chords). The pad moves the \
             ring only while this window is in front."
                .to_owned(),
        );
        self.nav.open(SheetData::Help {
            title: "Help".to_owned(),
            lines,
        });
    }

    /// Hides the window (the tray and the chords keep working).
    pub fn hide(&self) {
        if let Some(w) = self.win.get() {
            w.hide();
        }
    }

    pub fn minimize(&self) {
        if let Some(w) = self.win.get() {
            w.minimize();
        }
    }

    /// The chord `mdrv:dashboard`: the window shows in front, or hides.
    pub fn toggle_visibility(&self) {
        let Some(w) = self.win.get() else {
            return;
        };
        match w.state() {
            Some(s) if s.visible || s.minimized => w.hide(),
            _ => {
                w.show();
                w.focus();
            }
        }
    }

    /// Whether the window is on the screen with the keyboard focus: the
    /// daemon lets P1 drive the dashboard only then.
    fn has_focus(&self) -> bool {
        self.win
            .get()
            .and_then(|w| w.state())
            .is_some_and(|s| s.visible && s.focused)
    }
}

/// The keyboard beside the pad, bound in the app's root so every window
/// has them: the pad's keys, then the keys of the moment. A text field
/// keeps the keys that edit text (`When::Auto`); the two that leave or
/// save the panel take it even there.
pub fn bind_keys(ui: &Ui) {
    let plain = [
        ("up", NavKey::Up),
        ("down", NavKey::Down),
        ("left", NavKey::Left),
        ("right", NavKey::Right),
        ("space", NavKey::Confirm),
        ("backspace", NavKey::Circle),
        ("tab", NavKey::R1),
        ("shift+tab", NavKey::L1),
        ("pageup", NavKey::L1),
        ("pagedown", NavKey::R1),
        ("[", NavKey::L2),
        ("]", NavKey::R2),
        ("home", NavKey::L3),
        ("m", NavKey::Options),
        ("f1", NavKey::Triangle),
        ("f12", NavKey::Share),
    ];
    for (name, key) in plain {
        let ui = ui.clone();
        on_key(name, move |_| ui.key(key));
    }
    for (name, key) in [("enter", NavKey::Confirm), ("escape", NavKey::Circle)] {
        let ui = ui.clone();
        on_key_with(
            name,
            KeyOptions {
                when: When::Always,
                ..KeyOptions::default()
            },
            move |_| ui.key(key),
        );
    }
}

/// Carries what the pipe thread posted onto the screens and the
/// navigation: the pad's keys, the request to show or hide, the
/// keyboard's open-or-close, a line from a thread, the status, the
/// log. The focus is watched too: the daemon is told when the window
/// takes or loses it — or the keyboard opens or closes, which keeps
/// the keys coming while the dashboard is not the one in front
/// (`nav_on` is what it was last told). `seen` is the last
/// show-or-hide request handled and `kb_seen` the last keyboard
/// toggle; `focus_for` counts the ticks a freshly opened text field is
/// still asked for the keyboard focus (its panel is built a frame
/// later). Runs on the engine's thread, about 60 times a second.
pub fn tick(
    ui: &Ui,
    seen: &Cell<u64>,
    kb_seen: &Cell<u64>,
    focus_for: &Cell<u32>,
    nav_on: &Cell<bool>,
) {
    let (keys, toggle, osk, note, reloaded, status, log, connected) = {
        let mut c = ui.cell.lock().unwrap();
        (
            std::mem::take(&mut c.nav),
            c.toggle,
            c.osk,
            std::mem::take(&mut c.cfg_msg),
            std::mem::take(&mut c.reload_msg),
            c.status.clone(),
            c.log.clone(),
            c.connected,
        )
    };
    if toggle != seen.get() {
        seen.set(toggle);
        ui.toggle_visibility();
    }
    // The `mdrv:keyboard` chord: the keyboard window goes up, or down
    // (`set_open` tells the daemon and resets the core on the way).
    if osk != kb_seen.get() {
        kb_seen.set(osk);
        crate::osk::set_open(&ui.kb, !ui.kb.open.get());
    }
    // The chord legend's shows and closes, in order (a `legend` while
    // the card is up swaps its rows and restarts its hold).
    let legends = {
        let mut c = ui.cell.lock().unwrap();
        std::mem::take(&mut c.legend)
    };
    for msg in legends {
        match msg {
            LegendMsg::Show { rows, hold_ms, at } => {
                ui.legend_rows.set(
                    rows.into_iter()
                        .map(|(button, what)| {
                            (SharedString::from(button), SharedString::from(what))
                        })
                        .collect(),
                );
                ui.legend_hold_ms.set(hold_ms);
                ui.legend_seen.set(ui.legend_seen.get() + 1);
                ui.legend_at.set(Some(at));
                ui.legend_open.set(true);
            }
            LegendMsg::Close => {
                ui.legend_at.set(None);
                ui.legend_open.set(false);
            }
        }
    }
    if !note.is_empty() {
        ui.report(note);
    }
    if !reloaded.is_empty() {
        ui.reload_msg.set(reloaded);
    }
    // What changed only is copied into the signals.
    if connected != ui.connected.get() {
        ui.connected.set(connected);
    }
    let pad_cmds = status.caps.iter().any(|c| c == "pad");
    if pad_cmds != ui.pad_cmds.get() {
        ui.pad_cmds.set(pad_cmds);
    }
    if status != ui.status.get() {
        let sig = pads_sig(&status);
        ui.status.set(status);
        if sig != ui.pads_sig.get() {
            ui.pads_sig.set(sig);
        }
    }
    if log != ui.logtail.get() {
        ui.logtail.set(log);
    }
    // The daemon forwards the pad's keys while the dashboard has the
    // focus — or while the keyboard is up, which owns them then (the
    // union is what `nav-on` covers). Nothing applies when neither is
    // live, whatever an older daemon still sends.
    let live = ui.has_focus() || ui.kb.open.get();
    if live != nav_on.get() {
        nav_on.set(live);
        ui.cell.lock().unwrap().nav_wanted = live;
        ui.cmds.lock().unwrap().push_back(Cmd::Nav(live));
    }
    // A Disconnect chip armed for a second press reverts after 5 s.
    if !ui.disarm_pad.get().is_empty() {
        let expired = ui
            .disarm_at
            .lock()
            .unwrap()
            .is_some_and(|t| t.elapsed().as_secs() >= 5);
        if expired {
            ui.disarm_disconnect();
        }
    }
    let circle_confirm = ui.knobs.get().circle_confirm;
    if live {
        for code in keys {
            if let Some(k) = NavKey::parse(&code) {
                ui.key(pad_key(k, circle_confirm));
            }
        }
    }
    ui.nav.sync();
    if ui.nav.sheet().get() == Some(Sheet::Value) {
        if focus_for.get() > 0 {
            focus_for.set(focus_for.get() - 1);
            ui.value_input.focus();
            ui.value_input.select_all();
        }
    } else {
        focus_for.set(16);
    }
}

/// Posts a line for above the footer from a thread that is not the
/// engine's (the tick shows it).
pub fn post_note(cell: &CellRef, msg: impl Into<String>) {
    cell.lock().unwrap().cfg_msg = msg.into();
}

#[cfg(test)]
mod tests {
    use super::*;

    const CFG: &str = "[daemon]\ntouch_mode = 'absolute'\ntouch_sens = 2.0\ntap_ms = 150\n\
                       margin = 8\nfocus_guard = false\n[ps]\nmode = 'swallow'\n[chords]\n\
                       trigger_threshold = 40\n[usb]\nvolume = 60\nroute = 'jack'\n[bt]\n\
                       volume = 30\nhaptics = false\nhaptic_gain = 1.50\naudio = true\n\
                       [capture]\ntoast_opacity = 70\ntoast_pos = 'bottom-right'\n";

    #[test]
    fn knobs_come_from_the_file_and_default_elsewhere() {
        let k = read_knobs(Some(CFG));
        assert_eq!(k.touch_mode, "absolute");
        assert_eq!(k.touch_sens, 2.0);
        assert_eq!(k.tap_ms, 150);
        assert_eq!(k.long_ms, 450, "not in the file: the default");
        assert_eq!(k.margin, 8);
        assert!(!k.focus_guard);
        assert_eq!(k.ps_mode, "swallow");
        assert_eq!(k.threshold, 40);
        assert_eq!(k.usb_volume, 60);
        assert_eq!(k.usb_route, "jack");
        assert_eq!(k.bt_volume, 30);
        assert!(!k.bt_haptics);
        assert_eq!(k.bt_gain, 1.5);
        assert!(k.bt_audio);
        assert_eq!(k.toast_opacity, 70);
        assert_eq!(k.toast_pos, "bottom-right");
        assert!(k.circle_confirm, "circle selects by default");
        assert_eq!(read_knobs(None), Knobs::default());
        assert_eq!(read_knobs(Some("not toml")), Knobs::default());
        assert!(!read_knobs(Some("[gui]\ncircle_confirm = false\n")).circle_confirm);
        assert!(read_knobs(Some("[gui]\ncircle_confirm = true\n")).circle_confirm);
    }

    #[test]
    fn notify_knobs_default_and_read_the_notify_section() {
        let d = read_knobs(None);
        assert!(d.notify_enabled && d.notify_mouse && d.notify_pad_battery);
        assert_eq!(d.notify_battery_low, 20);
        assert_eq!(d.notify_hold_ms, 2400);
        let k = read_knobs(Some(
            "[notify]\nenabled = false\nmouse = false\nbattery_low = 15\nhold_ms = 3000\n",
        ));
        assert!(!k.notify_enabled);
        assert!(!k.notify_mouse);
        assert!(k.notify_pin);
        assert_eq!(k.notify_battery_low, 15);
        assert_eq!(k.notify_hold_ms, 3000);
        let clamped = read_knobs(Some("[notify]\nbattery_low = 500\nhold_ms = 50\n"));
        assert_eq!(clamped.notify_battery_low, 100);
        assert_eq!(clamped.notify_hold_ms, 600);
    }

    #[test]
    fn circle_confirm_swaps_only_confirm_and_back() {
        assert_eq!(pad_key(NavKey::Confirm, true), NavKey::Circle);
        assert_eq!(pad_key(NavKey::Circle, true), NavKey::Confirm);
        assert_eq!(pad_key(NavKey::Confirm, false), NavKey::Confirm);
        assert_eq!(pad_key(NavKey::Circle, false), NavKey::Circle);
        for k in [
            NavKey::Up,
            NavKey::Down,
            NavKey::Left,
            NavKey::Right,
            NavKey::Triangle,
            NavKey::Square,
            NavKey::Options,
            NavKey::Share,
            NavKey::L1,
            NavKey::R1,
            NavKey::L2,
            NavKey::R2,
            NavKey::L3,
            NavKey::R3,
        ] {
            assert_eq!(pad_key(k, true), k);
        }
    }

    #[test]
    fn pads_sig_names_the_pads_not_their_charge() {
        let mut a = Status {
            pad: true,
            pads: vec![crate::PadSnapshot {
                identity: "a".into(),
                model: "dualsense".into(),
                transport: "usb".into(),
                p1: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let sig = pads_sig(&a);
        a.pads[0].battery = Some(50);
        a.pads[0].charging = Some("charging".into());
        assert_eq!(pads_sig(&a), sig, "a battery tick is not a new list");
        a.pads[0].brightness = Some(1);
        assert_ne!(pads_sig(&a), sig, "a brightness step is");
        a.pads[0].brightness = None;
        a.pads[0].pattern = Some(3);
        assert_ne!(pads_sig(&a), sig, "a pattern step is");
        a.pads[0].p1 = false;
        assert_ne!(pads_sig(&a), sig, "the player order is");
    }
}
