//! PS-led chords, Linux mdrv-ds semantics: hold PS, press a bound button,
//! action fires once. The chord button press (and PS in swallow mode) is
//! masked from the consumer until PS is released.

use crate::buttons::{self, Btn, Shape};
use crate::config::ChordsCfg;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Shell(String),
    MouseToggle,
    /// Send a Windows key combo from the daemon: hold `mods`, tap `key`,
    /// release `mods` (SendInput-order keybd_event, on a side thread).
    /// The built-in `mdrv:*` names below map here, and `keys:<mod>+…+<key>`
    /// builds any combo straight from config.
    Combo(Vec<u16>, u16),
    /// PS5-Share: the daemon captures the whole virtual desktop itself
    /// (GDI + gdiplus PNG under Pictures\Screenshots), plays a shutter
    /// click and pushes a status event for the GUI's corner card.
    Capture,
    /// Master volume step via WASAPI (IAudioEndpointVolume) instead of
    /// injected media keys: the daemon knows the resulting percent and
    /// mute state and pushes them for the GUI's volume card.
    VolUp,
    VolDown,
    VolMute,
    /// DanteTL integration: toggle its translation overlay / start-stop
    /// capture through the app's local command pipe, no keyboard input.
    DanteOverlay,
    DanteCapture,
    /// Start the fullscreen game launcher (`mdrv-ds-launcher.exe`); a
    /// second instance exits quietly, so re-summoning is harmless.
    Launcher,
    /// Pin the foreground window (the game) on top of pop-ups; a
    /// second fire unpins it.
    Pin,
    /// Toggle the dashboard window (shown to hidden and back); with no
    /// GUI running, start one.
    Dashboard,
    /// Show the chord legend: a topmost GUI popup listing every
    /// `[chords]` binding, until the next new button press or
    /// `[chords] legend_ms`.
    Legend,
    /// Toggle the on-screen keyboard: the gamepad-driven keyboard
    /// window the GUI draws.
    Keyboard,
}

/// Per-binding repeat, xset-style: `delay_ms` after the first fire
/// before repeats begin, then one fire every `repeat_ms` while the
/// chord stays held (PS + button past threshold). Configured with an
/// `@delay/repeat` suffix on the binding (`mdrv:vol-up@300/120`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Repeat {
    pub delay_ms: u32,
    pub repeat_ms: u32,
}

/// Virtual-key codes the named combos use (`send_combo` feeds them to
/// keybd_event; letters and digits are their ASCII codes).
pub const VK_WIN: u16 = 0x5B;
pub const VK_CTRL: u16 = 0x11;
pub const VK_SHIFT: u16 = 0x10;
pub const VK_ALT: u16 = 0x12;
pub const VK_SNAPSHOT: u16 = 0x2C;
pub const VK_VOLUME_UP: u16 = 0xAF;
pub const VK_VOLUME_DOWN: u16 = 0xAE;
pub const VK_VOLUME_MUTE: u16 = 0xAD;
pub const VK_MEDIA_PLAY_PAUSE: u16 = 0xB3;
pub const VK_MEDIA_NEXT_TRACK: u16 = 0xB0;
pub const VK_MEDIA_PREV_TRACK: u16 = 0xB1;
pub const VK_LEFT: u16 = 0x25;
pub const VK_RIGHT: u16 = 0x27;

/// `keys:` spellings, name -> VK. The first entry for a code is the
/// canonical one `spec()` prints back; letters, digits, F1-F24 and hex
/// `0xNN` work without being listed.
const KEY_NAMES: &[(&str, u16)] = &[
    ("win", VK_WIN),
    ("lwin", VK_WIN),
    ("rwin", VK_WIN),
    ("meta", VK_WIN),
    ("ctrl", VK_CTRL),
    ("control", VK_CTRL),
    ("shift", VK_SHIFT),
    ("alt", VK_ALT),
    ("menu", VK_ALT),
    ("tab", 0x09),
    ("enter", 0x0D),
    ("return", 0x0D),
    ("esc", 0x1B),
    ("escape", 0x1B),
    ("space", 0x20),
    ("back", 0x08),
    ("backspace", 0x08),
    ("del", 0x2E),
    ("delete", 0x2E),
    ("ins", 0x2D),
    ("insert", 0x2D),
    ("home", 0x24),
    ("end", 0x23),
    ("pgup", 0x21),
    ("pgdn", 0x22),
    ("pgdown", 0x22),
    ("left", VK_LEFT),
    ("up", 0x26),
    ("right", VK_RIGHT),
    ("down", 0x28),
    ("prtsc", VK_SNAPSHOT),
    ("printscreen", VK_SNAPSHOT),
    ("snapshot", VK_SNAPSHOT),
    ("volup", VK_VOLUME_UP),
    ("voldown", VK_VOLUME_DOWN),
    ("mute", VK_VOLUME_MUTE),
    ("play", VK_MEDIA_PLAY_PAUSE),
    ("playpause", VK_MEDIA_PLAY_PAUSE),
    ("next", VK_MEDIA_NEXT_TRACK),
    ("prev", VK_MEDIA_PREV_TRACK),
    ("stop", 0xB2),
];

/// The built-in `mdrv:*` combos, (modifiers, key, config name). `parse`
/// accepts the name, `spec` prints it back; aliases live only in parse.
const COMBO_NAMES: &[(&[u16], u16, &str)] = &[
    (&[VK_WIN, VK_SHIFT], b'S' as u16, "mdrv:snip"),
    (&[VK_WIN], VK_SNAPSHOT, "mdrv:shot-full"),
    (&[VK_WIN, VK_ALT], b'G' as u16, "mdrv:clip-save"),
    (&[VK_WIN, VK_ALT], b'R' as u16, "mdrv:rec"),
    (&[VK_WIN], b'G' as u16, "mdrv:gamebar"),
    (&[], VK_MEDIA_PLAY_PAUSE, "mdrv:play"),
    (&[], VK_MEDIA_NEXT_TRACK, "mdrv:next"),
    (&[], VK_MEDIA_PREV_TRACK, "mdrv:prev"),
    (&[VK_WIN], b'D' as u16, "mdrv:desktop"),
    (&[VK_WIN], 0x09, "mdrv:task-view"),
    (&[VK_WIN, VK_CTRL], VK_LEFT, "mdrv:vd-left"),
    (&[VK_WIN, VK_CTRL], VK_RIGHT, "mdrv:vd-right"),
];

impl Action {
    fn parse(s: &str) -> Option<Action> {
        if let Some(cmd) = s.strip_prefix("shell:") {
            return Some(Action::Shell(cmd.to_string()));
        }
        if let Some(keys) = s.strip_prefix("keys:") {
            return parse_keys(keys);
        }
        match s.to_ascii_lowercase().as_str() {
            "mdrv:mouse-toggle" | "mouse:toggle" => Some(Action::MouseToggle),
            // PS5-style Share: instant full-screen capture, saved by the
            // daemon (no region UI, no Snipping Tool).
            "mdrv:shot" | "mdrv:screenshot" | "mdrv:capture" => Some(Action::Capture),
            // Region snip instead (Win+Shift+S opens the selection UI).
            "mdrv:snip" => Some(Action::Combo(vec![VK_WIN, VK_SHIFT], b'S' as u16)),
            // Win+PrtScn: every display saved to Pictures\Screenshots.
            "mdrv:shot-full" | "mdrv:printscreen" => Some(Action::Combo(vec![VK_WIN], VK_SNAPSHOT)),
            // Game Bar capture: save the last 30 s / toggle recording.
            "mdrv:clip-save" | "mdrv:clip" => {
                Some(Action::Combo(vec![VK_WIN, VK_ALT], b'G' as u16))
            }
            "mdrv:rec" | "mdrv:record" => Some(Action::Combo(vec![VK_WIN, VK_ALT], b'R' as u16)),
            "mdrv:gamebar" => Some(Action::Combo(vec![VK_WIN], b'G' as u16)),
            "mdrv:vol-up" => Some(Action::VolUp),
            "mdrv:vol-down" => Some(Action::VolDown),
            "mdrv:mute" => Some(Action::VolMute),
            "mdrv:play" | "mdrv:play-pause" => Some(Action::Combo(vec![], VK_MEDIA_PLAY_PAUSE)),
            "mdrv:next" => Some(Action::Combo(vec![], VK_MEDIA_NEXT_TRACK)),
            "mdrv:prev" => Some(Action::Combo(vec![], VK_MEDIA_PREV_TRACK)),
            "mdrv:desktop" => Some(Action::Combo(vec![VK_WIN], b'D' as u16)),
            "mdrv:task-view" => Some(Action::Combo(vec![VK_WIN], 0x09)),
            "mdrv:vd-left" => Some(Action::Combo(vec![VK_WIN, VK_CTRL], VK_LEFT)),
            "mdrv:vd-right" => Some(Action::Combo(vec![VK_WIN, VK_CTRL], VK_RIGHT)),
            // DanteTL (translation overlay): direct pipe commands.
            "mdrv:dantetl-overlay" | "mdrv:dtl-overlay" => Some(Action::DanteOverlay),
            "mdrv:dantetl-capture" | "mdrv:dtl-capture" => Some(Action::DanteCapture),
            // The fullscreen game launcher; while it is open the daemon's
            // nav bridge drives it with the D-pad / cross / circle.
            "mdrv:launcher" => Some(Action::Launcher),
            "mdrv:pin" | "mdrv:always-on-top" => Some(Action::Pin),
            // The dashboard; while it has the focus the daemon's nav
            // bridge drives it with the D-pad / cross / circle.
            "mdrv:dashboard" | "mdrv:toggle-gui" => Some(Action::Dashboard),
            // The chord legend popup: the GUI lists every `[chords]`
            // binding until the next new button press / `legend_ms`.
            "mdrv:legend" | "mdrv:chord-legend" | "mdrv:chords" | "mdrv:help" => {
                Some(Action::Legend)
            }
            // The on-screen keyboard window: while it is open the
            // daemon keeps feeding nav keys and the right stick moves
            // the window instead of the cursor.
            "mdrv:keyboard" | "mdrv:osk" | "osk:toggle" => Some(Action::Keyboard),
            _ => None,
        }
    }

    /// The config string that parses back to this action: the built-in
    /// name when one matches, else a rebuilt `keys:`.
    pub fn spec(&self) -> String {
        match self {
            Action::Shell(s) => format!("shell:{s}"),
            Action::MouseToggle => String::from("mdrv:mouse-toggle"),
            Action::Capture => String::from("mdrv:shot"),
            Action::VolUp => String::from("mdrv:vol-up"),
            Action::VolDown => String::from("mdrv:vol-down"),
            Action::VolMute => String::from("mdrv:mute"),
            Action::DanteOverlay => String::from("mdrv:dantetl-overlay"),
            Action::DanteCapture => String::from("mdrv:dantetl-capture"),
            Action::Pin => String::from("mdrv:pin"),
            Action::Dashboard => String::from("mdrv:dashboard"),
            Action::Launcher => String::from("mdrv:launcher"),
            Action::Legend => String::from("mdrv:legend"),
            Action::Keyboard => String::from("mdrv:keyboard"),
            Action::Combo(mods, key) => {
                for (m, k, name) in COMBO_NAMES {
                    if mods.as_slice() == *m && key == k {
                        return String::from(*name);
                    }
                }
                let mut parts: Vec<String> = Vec::new();
                for m in mods {
                    parts.push(match name_of(*m) {
                        Some(n) => String::from(n),
                        None => format!("0x{m:02X}"),
                    });
                }
                parts.push(match name_of(*key) {
                    Some(n) => String::from(n),
                    None => format!("0x{key:02X}"),
                });
                format!("keys:{}", parts.join("+"))
            }
        }
    }

    /// The human label the chord legend shows for this action. Shell
    /// rows carry the full command (the GUI truncates); combos print
    /// pretty key names joined with `+` (`Win+Shift+S`).
    pub fn describe(&self) -> String {
        match self {
            Action::Shell(cmd) => format!("Run: {cmd}"),
            Action::MouseToggle => String::from("Toggle touchpad mouse"),
            Action::Capture => String::from("Screenshot"),
            Action::VolUp => String::from("Volume up"),
            Action::VolDown => String::from("Volume down"),
            Action::VolMute => String::from("Mute"),
            Action::DanteOverlay => String::from("DanteTL overlay"),
            Action::DanteCapture => String::from("DanteTL capture"),
            Action::Launcher => String::from("Game launcher"),
            Action::Pin => String::from("Pin the game on top"),
            Action::Dashboard => String::from("Toggle dashboard"),
            Action::Legend => String::from("This legend"),
            Action::Keyboard => String::from("On-screen keyboard"),
            Action::Combo(mods, key) => {
                let mut parts: Vec<String> = mods.iter().map(|m| pretty_key(*m)).collect();
                parts.push(pretty_key(*key));
                parts.join("+")
            }
        }
    }
}

/// Name -> VK for `keys:` bindings, the reverse of `name_of`.
fn vk_of(s: &str) -> Option<u16> {
    let l = s.to_ascii_lowercase();
    for (name, vk) in KEY_NAMES {
        if *name == l {
            return Some(*vk);
        }
    }
    if let Some(rest) = l.strip_prefix('f') {
        if let Ok(n) = rest.parse::<u8>() {
            if (1..=24).contains(&n) {
                return Some(0x6F + n as u16); // VK_F1 = 0x70
            }
        }
    }
    let b = l.as_bytes();
    if b.len() == 1 && b[0].is_ascii_alphanumeric() {
        // Letter VKs are the UPPERCASE ASCII codes (VK_S = 0x53; the
        // lowercase byte 0x73 would be F4).
        return Some(b[0].to_ascii_uppercase() as u16);
    }
    let hex = l.trim_start_matches("0x");
    u16::from_str_radix(hex, 16).ok()
}

/// VK -> canonical `keys:` name (first KEY_NAMES entry for the code).
fn name_of(vk: u16) -> Option<&'static str> {
    KEY_NAMES.iter().find(|(_, v)| *v == vk).map(|(n, _)| *n)
}

/// VK -> legend label: `name_of` title-cased (`win` -> `Win`, `ctrl`
/// -> `Ctrl`, others capitalized), single letters/digits as themselves
/// (`D`, `5`), F-keys as `F5`, anything else hex like `spec()` prints.
fn pretty_key(vk: u16) -> String {
    if let Some(n) = name_of(vk) {
        let mut c = n.chars();
        return match c.next() {
            Some(f) => f.to_ascii_uppercase().to_string() + c.as_str(),
            None => String::from(n),
        };
    }
    if vk < 0x100 {
        let b = vk as u8;
        if b.is_ascii_uppercase() || b.is_ascii_digit() {
            return (b as char).to_string();
        }
    }
    if (0x70..=0x87).contains(&vk) {
        return format!("F{}", vk - 0x70 + 1); // VK_F1 = 0x70
    }
    format!("0x{vk:02X}")
}

/// `keys:win+alt+g` -> hold Win+Alt, tap G. Every part but the last is a
/// modifier; parts come from `vk_of` (names, letters/digits, F-keys, hex).
fn parse_keys(s: &str) -> Option<Action> {
    let parts: Vec<&str> = s.split('+').map(str::trim).collect();
    if parts.is_empty() || parts.len() > 4 || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    let key = vk_of(parts[parts.len() - 1])?;
    let mut mods = Vec::new();
    for p in &parts[..parts.len() - 1] {
        mods.push(vk_of(p)?);
    }
    Some(Action::Combo(mods, key))
}

/// Parses a full binding string: `action` optionally followed by an
/// `@delay/repeat` suffix (`mdrv:vol-up@300/120`). Volume steps carry a
/// default repeat, so plain `mdrv:vol-up` repeats out of the box while
/// `@0/0`-free other actions fire once per PS cycle.
pub fn parse_binding(s: &str) -> Option<(Action, Option<Repeat>)> {
    let (main, rep) = match s.split_once('@') {
        Some((m, r)) => (m, Some(parse_repeat(r)?)),
        None => (s, None),
    };
    let action = Action::parse(main)?;
    let repeat = rep.or_else(|| default_repeat(&action));
    Some((action, repeat))
}

/// `delay/repeat` in milliseconds; both required, sane bounds.
fn parse_repeat(r: &str) -> Option<Repeat> {
    let (d, p) = r.split_once('/')?;
    let delay_ms: u32 = d.trim().parse().ok()?;
    let repeat_ms: u32 = p.trim().parse().ok()?;
    if delay_ms == 0 || repeat_ms == 0 || delay_ms > 60_000 || repeat_ms > 60_000 {
        return None;
    }
    Some(Repeat {
        delay_ms,
        repeat_ms,
    })
}

/// Actions that repeat without an explicit `@` suffix: hold-to-turn
/// volume feels right (PS5 does it), everything else stays fire-once.
fn default_repeat(action: &Action) -> Option<Repeat> {
    match action {
        Action::VolUp | Action::VolDown => Some(Repeat {
            delay_ms: 400,
            repeat_ms: 140,
        }),
        _ => None,
    }
}

/// The config string that parses back to (action, repeat): `spec()` plus
/// the `@delay/repeat` suffix unless the repeat is the action's default.
pub fn binding_spec(action: &Action, repeat: Option<Repeat>) -> String {
    let mut s = action.spec();
    if let Some(r) = repeat {
        if default_repeat(action) != Some(r) {
            s.push_str(&format!("@{}/{}", r.delay_ms, r.repeat_ms));
        }
    }
    s
}

/// Legend rows for the chord-legend popup: (button display name, human
/// action label) per `[chords]` entry, ordered by the canonical
/// `Btn::ALL` order; keys that name no button go last, alphabetical.
/// Bindings that fail to parse keep their raw spec as the label so the
/// row still shows what the config says.
pub fn legend_rows(cfg: &ChordsCfg) -> Vec<(String, String)> {
    let mut rows: Vec<(String, String)> = Vec::new();
    let mut unknown: Vec<(&String, &String)> = Vec::new();
    for (key, binding) in &cfg.map {
        if Btn::parse(key).is_none() {
            unknown.push((key, binding));
        }
    }
    for btn in Btn::ALL {
        let label = button_label(btn);
        for (key, binding) in &cfg.map {
            if Btn::parse(key) == Some(btn) {
                rows.push((label.clone(), legend_label(binding)));
            }
        }
    }
    unknown.sort_by_key(|x| x.0.to_ascii_lowercase());
    for (key, binding) in unknown {
        rows.push((key.clone(), legend_label(binding)));
    }
    rows
}

/// The legend's second column for one binding value: `describe()` when
/// it parses, the raw spec otherwise.
fn legend_label(binding: &str) -> String {
    match parse_binding(binding) {
        Some((action, _)) => action.describe(),
        None => String::from(binding),
    }
}

/// `Btn::name()` with a capitalized first letter for display
/// (`square` -> `Square`; `L2` / `PS` already read fine).
fn button_label(btn: Btn) -> String {
    let name = btn.name();
    let mut c = name.chars();
    match c.next() {
        Some(f) => f.to_ascii_uppercase().to_string() + c.as_str(),
        None => String::from(name),
    }
}

pub struct Chord {
    pub button: Btn,
    pub action: Action,
    pub repeat: Option<Repeat>,
}

pub struct Engine {
    chords: Vec<Chord>,
    /// Button state from the previous report (edge detection).
    held: Vec<bool>,
    /// Next repeat-fire deadline per chord (repeating chords only).
    next_fire: Vec<Option<Instant>>,
    /// Analog byte threshold for L2/R2 chord buttons (from
    /// `[chords] trigger_threshold`, percent of pull).
    trigger_at: u8,
}

impl Engine {
    pub fn new(cfg: &ChordsCfg) -> Engine {
        let mut chords = Vec::new();
        for (name, binding) in &cfg.map {
            let Some(button) = Btn::parse(name) else {
                continue;
            };
            let Some((action, repeat)) = parse_binding(binding) else {
                continue;
            };
            chords.push(Chord {
                button,
                action,
                repeat,
            });
        }
        let n = chords.len();
        // Percent of pull -> analog byte (floor 1% so 0 never fires).
        let pct = cfg.trigger_threshold.clamp(1, 100) as u16;
        Engine {
            chords,
            held: vec![false; n],
            next_fire: vec![None; n],
            trigger_at: ((pct * 255) / 100) as u8,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.chords.is_empty()
    }

    pub fn chords(&self) -> &[Chord] {
        &self.chords
    }

    /// Advance the state machine on one report; returns fired chord
    /// actions with a `repeat` flag (false on the initial fire, true on
    /// hold-repeats). Chords fire on press edges while PS is held, so a
    /// button can be tapped - or L2/R2 alternated - repeatedly without
    /// releasing PS. Repeating chords keep firing every `repeat_ms`
    /// while PS + button stay held (after `delay_ms`).
    pub fn step(&mut self, buf: &[u8], shape: Shape) -> Vec<(Btn, Action, bool)> {
        let ps_down = buttons::down(buf, shape, Btn::Ps);
        let now = Instant::now();
        let mut fired = Vec::new();
        for (i, c) in self.chords.iter().enumerate() {
            let down = self.chord_down(buf, shape, c.button);
            let was = self.held[i];
            self.held[i] = down;
            if !ps_down {
                // PS released: stop repeats; edges re-arm naturally.
                self.next_fire[i] = None;
                continue;
            }
            if down && !was {
                self.next_fire[i] = c
                    .repeat
                    .map(|r| now + Duration::from_millis(r.delay_ms as u64));
                fired.push((c.button, c.action.clone(), false));
            } else if down && was {
                if let Some(deadline) = self.next_fire[i] {
                    if now >= deadline {
                        let ms = c.repeat.map(|r| r.repeat_ms).unwrap_or(140);
                        self.next_fire[i] = Some(now + Duration::from_millis(ms as u64));
                        fired.push((c.button, c.action.clone(), true));
                    }
                }
            } else {
                // Button released (PS still held): stop repeating.
                self.next_fire[i] = None;
            }
        }
        fired
    }

    /// Chord-button down check; L2/R2 use the configured analog pull
    /// threshold instead of the global default.
    fn chord_down(&self, buf: &[u8], shape: Shape, button: Btn) -> bool {
        held(buf, shape, self.trigger_at, button)
    }

    /// The analog byte threshold L2/R2 chord buttons fire past
    /// (`[chords] trigger_threshold` as a byte); readers hand it to
    /// `pressed_bits` for the same report they give `step`.
    pub fn trigger_at(&self) -> u8 {
        self.trigger_at
    }

    /// Chord buttons to swallow from this report: any bound button while
    /// PS is held (engaged), continuing until PS is released — so the
    /// button release never surfaces as a fresh press.
    pub fn mask_buttons(&self, buf: &[u8], shape: Shape) -> Vec<Btn> {
        if self.chords.is_empty() || !buttons::down(buf, shape, Btn::Ps) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for c in &self.chords {
            if buttons::down(buf, shape, c.button) || self.engaged(buf, shape, c.button) {
                if !out.contains(&c.button) {
                    out.push(c.button);
                }
            }
        }
        out
    }

    fn engaged(&self, _buf: &[u8], _shape: Shape, button: Btn) -> bool {
        // Currently held (down in the latest report seen by step()).
        self.chords
            .iter()
            .enumerate()
            .any(|(i, c)| c.button == button && self.held[i])
    }
}

/// Chord-button down check: L2/R2 read the analog trigger against
/// `trigger_at`, every other button is a plain bit. One parser for the
/// engine's edge detection and `pressed_bits`.
fn held(buf: &[u8], shape: Shape, trigger_at: u8, button: Btn) -> bool {
    if matches!(button, Btn::L2 | Btn::R2) {
        buttons::trigger(buf, shape, button) > trigger_at
    } else {
        buttons::down(buf, shape, button)
    }
}

/// Which chord buttons are held in this report, PS included: bit i is
/// `Btn::ALL[i]` (the canonical dump order). The chord legend uses it
/// to see the first press of a button that was up when it appeared.
pub fn pressed_bits(buf: &[u8], shape: Shape, trigger_at: u8) -> u64 {
    let mut bits = 0u64;
    for (i, b) in Btn::ALL.iter().enumerate() {
        if held(buf, shape, trigger_at, *b) {
            bits |= 1 << i;
        }
    }
    bits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ChordsCfg;

    fn cfg() -> ChordsCfg {
        let mut map = std::collections::BTreeMap::new();
        map.insert("r3".into(), "mdrv:mouse-toggle".into());
        ChordsCfg::from_table(map)
    }

    fn usb_with(ps: bool, r3: bool) -> Vec<u8> {
        let mut buf = vec![0u8; 64];
        buf[0] = 0x01;
        if ps {
            buf[10] |= 0x01;
        }
        if r3 {
            buf[9] |= 0x80;
        }
        buf
    }

    #[test]
    fn pin_spec_round_trips() {
        let mut map = std::collections::BTreeMap::new();
        map.insert("r3".into(), "mdrv:always-on-top".into());
        let mut e = Engine::new(&ChordsCfg::from_table(map));
        let fired = e.step(&usb_with(true, true), Shape::Usb);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].1.spec(), "mdrv:pin");
    }

    #[test]
    fn dashboard_spec_round_trips() {
        let mut map = std::collections::BTreeMap::new();
        map.insert("triangle".into(), "mdrv:toggle-gui".into());
        let mut e = Engine::new(&ChordsCfg::from_table(map));
        let mut b = usb_with(true, false);
        b[8] |= 0x80; // triangle
        let fired = e.step(&b, Shape::Usb);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].1.spec(), "mdrv:dashboard");
    }

    #[test]
    fn analog_trigger_chord_fires() {
        let mut map = std::collections::BTreeMap::new();
        map.insert("l2".into(), "mdrv:vol-down".into());
        map.insert("r2".into(), "mdrv:vol-up".into());
        let mut e = Engine::new(&ChordsCfg::from_table(map));
        // USB input frame, PS held, both triggers fully pulled.
        let mut b = usb_with(true, false);
        b[5] = 0xFF;
        b[6] = 0xFF;
        assert_eq!(e.step(&b, Shape::Usb).len(), 2);
        // Held: no re-fire until PS is released.
        assert!(e.step(&b, Shape::Usb).is_empty());
        // Half-pulled still counts (threshold ~25%).
        let mut half = usb_with(true, false);
        half[6] = 0x41;
        let ps_up = usb_with(false, false);
        let _ = e.step(&ps_up, Shape::Usb);
        assert_eq!(e.step(&half, Shape::Usb).len(), 1);
    }

    #[test]
    fn triggers_rearm_so_alternating_fires_without_ps_release() {
        let mut map = std::collections::BTreeMap::new();
        map.insert("l2".into(), "mdrv:vol-down".into());
        map.insert("r2".into(), "mdrv:vol-up".into());
        map.insert("r3".into(), "mdrv:mouse-toggle".into());
        let mut e = Engine::new(&ChordsCfg::from_table(map));
        // PS held, L2 pulled: initial fire only.
        let mut l2 = usb_with(true, false);
        l2[5] = 0xFF;
        let fired = e.step(&l2, Shape::Usb);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].2, false, "initial fire");
        // L2 released (below the 0x30 hysteresis), PS still down.
        let idle = usb_with(true, false);
        let _ = e.step(&idle, Shape::Usb);
        // Alternate to R2: must fire without dropping PS.
        let mut r2 = usb_with(true, false);
        r2[6] = 0xFF;
        let fired = e.step(&r2, Shape::Usb);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].1, Action::VolUp);
        // And back to L2 again.
        let _ = e.step(&idle, Shape::Usb);
        let fired = e.step(&l2, Shape::Usb);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].1, Action::VolDown);
        // Face buttons re-fire on tap now too (edge semantics).
        let mut r3 = usb_with(true, true);
        r3[5] = 0xFF;
        let _ = e.step(&r3, Shape::Usb); // L2 pull + R3 press both fire
        let r3_up = usb_with(true, false);
        assert!(e.step(&r3_up, Shape::Usb).is_empty());
        // R3 re-tap fires again without dropping PS.
        let again = usb_with(true, true);
        assert_eq!(e.step(&again, Shape::Usb).len(), 1);
    }

    #[test]
    fn repeat_binding_parse_and_spec() {
        // Volume steps get the default hold-repeat.
        let (a, r) = parse_binding("mdrv:vol-up").unwrap();
        assert_eq!(a, Action::VolUp);
        assert_eq!(
            r,
            Some(Repeat {
                delay_ms: 400,
                repeat_ms: 140
            })
        );
        // Explicit suffix wins, on any action.
        let (a, r) = parse_binding("mdrv:rec@250/100").unwrap();
        assert_eq!(a, Action::parse("mdrv:rec").unwrap());
        assert_eq!(
            r,
            Some(Repeat {
                delay_ms: 250,
                repeat_ms: 100
            })
        );
        // Non-volume actions default to fire-once.
        let (_, r) = parse_binding("mdrv:mouse-toggle").unwrap();
        assert_eq!(r, None);
        // Junk suffixes are rejected whole.
        assert!(parse_binding("mdrv:rec@0/0").is_none());
        assert!(parse_binding("mdrv:rec@100").is_none());
        assert!(parse_binding("mdrv:rec@x/y").is_none());
        assert!(parse_binding("mdrv:bogus@100/100").is_none());
        // spec round-trips the suffix; the default suffix is omitted.
        assert_eq!(
            binding_spec(
                &Action::VolUp,
                Some(Repeat {
                    delay_ms: 400,
                    repeat_ms: 140
                })
            ),
            "mdrv:vol-up"
        );
        assert_eq!(
            binding_spec(
                &Action::VolUp,
                Some(Repeat {
                    delay_ms: 300,
                    repeat_ms: 90
                })
            ),
            "mdrv:vol-up@300/90"
        );
        let (a2, r2) = parse_binding(&binding_spec(
            &Action::VolDown,
            Some(Repeat {
                delay_ms: 300,
                repeat_ms: 90,
            }),
        ))
        .unwrap();
        assert_eq!(
            (a2, r2),
            (
                Action::VolDown,
                Some(Repeat {
                    delay_ms: 300,
                    repeat_ms: 90
                })
            )
        );
    }

    #[test]
    fn hold_repeat_fires_while_held() {
        let mut map = std::collections::BTreeMap::new();
        map.insert("r2".into(), "mdrv:vol-up@30/30".into());
        let mut e = Engine::new(&ChordsCfg::from_table(map));
        let mut b = usb_with(true, false);
        b[6] = 0xFF;
        // Initial fire, then nothing before the delay elapses.
        assert_eq!(e.step(&b, Shape::Usb).len(), 1);
        assert!(e.step(&b, Shape::Usb).is_empty());
        std::thread::sleep(std::time::Duration::from_millis(45));
        // Repeats keep coming while held.
        assert_eq!(e.step(&b, Shape::Usb).len(), 1);
        std::thread::sleep(std::time::Duration::from_millis(45));
        assert_eq!(e.step(&b, Shape::Usb).len(), 1);
        // Button released (PS still held): repeats stop, chord stays engaged.
        let up = usb_with(true, false);
        assert!(e.step(&up, Shape::Usb).is_empty());
        std::thread::sleep(std::time::Duration::from_millis(45));
        assert!(e.step(&up, Shape::Usb).is_empty());
    }

    #[test]
    fn trigger_threshold_from_config() {
        let mut map = std::collections::BTreeMap::new();
        map.insert("r2".into(), "mdrv:vol-up".into());
        let mut c = ChordsCfg::from_table(map);
        c.trigger_threshold = 50;
        let mut e = Engine::new(&c);
        // 25% pull (0x40) is below the 50% threshold (byte 127).
        let mut soft = usb_with(true, false);
        soft[6] = 0x40;
        assert!(e.step(&soft, Shape::Usb).is_empty());
        // Full pull fires.
        let mut hard = usb_with(true, false);
        hard[6] = 0xFF;
        assert_eq!(e.step(&hard, Shape::Usb).len(), 1);
    }

    #[test]
    fn fires_once_per_press() {
        let mut e = Engine::new(&cfg());
        let b = usb_with(true, true);
        assert_eq!(e.step(&b, Shape::Usb).len(), 1);
        assert!(e.step(&b, Shape::Usb).is_empty());
    }

    #[test]
    fn requires_ps() {
        let mut e = Engine::new(&cfg());
        let b = usb_with(false, true);
        assert!(e.step(&b, Shape::Usb).is_empty());
    }

    #[test]
    fn refires_after_release_while_ps_held() {
        let mut e = Engine::new(&cfg());
        let down = usb_with(true, true);
        assert_eq!(e.step(&down, Shape::Usb).len(), 1);
        let r3_up = usb_with(true, false);
        assert!(e.step(&r3_up, Shape::Usb).is_empty());
        // Re-tap fires again, PS never released.
        assert_eq!(e.step(&down, Shape::Usb).len(), 1);
        let ps_up = usb_with(false, false);
        let _ = e.step(&ps_up, Shape::Usb);
        assert_eq!(e.step(&down, Shape::Usb).len(), 1);
    }

    #[test]
    fn masks_while_ps_held() {
        let mut e = Engine::new(&cfg());
        let down = usb_with(true, true);
        let _ = e.step(&down, Shape::Usb);
        let m = e.mask_buttons(&down, Shape::Usb);
        assert!(m.contains(&Btn::R3));
        let r3_only = usb_with(true, false);
        assert!(e.mask_buttons(&r3_only, Shape::Usb).contains(&Btn::R3));
        let ps_up = usb_with(false, false);
        assert!(e.mask_buttons(&ps_up, Shape::Usb).is_empty());
    }

    #[test]
    fn builtin_combo_names_parse() {
        assert_eq!(Action::parse("mdrv:shot"), Some(Action::Capture));
        // Aliases resolve to the same action.
        assert_eq!(Action::parse("mdrv:screenshot"), Some(Action::Capture));
        assert_eq!(Action::parse("mdrv:capture"), Some(Action::Capture));
        assert_eq!(
            Action::parse("mdrv:snip"),
            Some(Action::Combo(vec![VK_WIN, VK_SHIFT], b'S' as u16))
        );
        assert_eq!(Action::parse("mdrv:clip"), Action::parse("mdrv:clip-save"));
        assert_eq!(Action::parse("mdrv:vol-up"), Some(Action::VolUp));
        assert_eq!(Action::parse("mdrv:mute"), Some(Action::VolMute));
        assert_eq!(
            Action::parse("mdrv:dantetl-overlay"),
            Some(Action::DanteOverlay)
        );
        assert_eq!(
            Action::parse("mdrv:dtl-capture"),
            Some(Action::DanteCapture)
        );
        assert_eq!(
            Action::parse("mdrv:vd-right"),
            Some(Action::Combo(vec![VK_WIN, VK_CTRL], VK_RIGHT))
        );
        // The keyboard chord and its aliases; it never repeats.
        assert_eq!(Action::parse("mdrv:keyboard"), Some(Action::Keyboard));
        assert_eq!(Action::parse("mdrv:osk"), Some(Action::Keyboard));
        assert_eq!(Action::parse("osk:toggle"), Some(Action::Keyboard));
        let (_, r) = parse_binding("mdrv:keyboard").unwrap();
        assert_eq!(r, None, "the keyboard never repeats");
        assert!(Action::parse("mdrv:bogus").is_none());
    }

    #[test]
    fn spec_round_trips_every_builtin() {
        for name in [
            "mdrv:shot",
            "mdrv:snip",
            "mdrv:shot-full",
            "mdrv:clip-save",
            "mdrv:rec",
            "mdrv:gamebar",
            "mdrv:vol-up",
            "mdrv:vol-down",
            "mdrv:mute",
            "mdrv:play",
            "mdrv:next",
            "mdrv:prev",
            "mdrv:desktop",
            "mdrv:task-view",
            "mdrv:vd-left",
            "mdrv:vd-right",
            "mdrv:mouse-toggle",
            "mdrv:dantetl-overlay",
            "mdrv:dantetl-capture",
            "mdrv:legend",
            "mdrv:keyboard",
        ] {
            let a = Action::parse(name).unwrap();
            assert_eq!(a.spec(), name, "spec must round-trip {name}");
            assert_eq!(Action::parse(&a.spec()), Some(a));
        }
    }

    #[test]
    fn keys_syntax_parses_and_specs_back() {
        let a = Action::parse("keys:win+shift+s").unwrap();
        assert_eq!(a, Action::Combo(vec![VK_WIN, VK_SHIFT], b'S' as u16));
        // Same combo as a built-in, so spec() prints the stable name.
        assert_eq!(a.spec(), "mdrv:snip");

        let a = Action::parse("keys:ctrl+alt+0x5A").unwrap();
        assert_eq!(a, Action::Combo(vec![VK_CTRL, VK_ALT], 0x5A));
        assert_eq!(a.spec(), "keys:ctrl+alt+0x5A");

        // No mods: single key tap. F-keys, letters, hex all resolve.
        assert_eq!(Action::parse("keys:f5"), Some(Action::Combo(vec![], 0x74)));

        assert!(Action::parse("keys:").is_none());
        assert!(Action::parse("keys:win+").is_none());
        assert!(Action::parse("keys:notakey").is_none());
        assert!(Action::parse("keys:win+zzz").is_none());
    }

    #[test]
    fn legend_parse_aliases_and_spec() {
        for name in [
            "mdrv:legend",
            "mdrv:chord-legend",
            "mdrv:chords",
            "mdrv:help",
        ] {
            assert_eq!(Action::parse(name), Some(Action::Legend), "{name}");
            let (a, r) = parse_binding(name).unwrap();
            assert_eq!(a, Action::Legend, "{name}");
            assert_eq!(r, None, "the legend never repeats");
            assert_eq!(a.spec(), "mdrv:legend");
        }
    }

    #[test]
    fn describe_labels() {
        let cases = [
            (
                Action::Shell(String::from("curl example.com")),
                "Run: curl example.com",
            ),
            (Action::MouseToggle, "Toggle touchpad mouse"),
            (Action::Capture, "Screenshot"),
            (Action::VolUp, "Volume up"),
            (Action::VolDown, "Volume down"),
            (Action::VolMute, "Mute"),
            (Action::DanteOverlay, "DanteTL overlay"),
            (Action::DanteCapture, "DanteTL capture"),
            (Action::Launcher, "Game launcher"),
            (Action::Pin, "Pin the game on top"),
            (Action::Dashboard, "Toggle dashboard"),
            (Action::Legend, "This legend"),
            (Action::Keyboard, "On-screen keyboard"),
        ];
        for (a, want) in cases {
            assert_eq!(a.describe(), want, "describe({a:?})");
        }
        // Combos: title-cased names, uppercase letters, F-keys, hex.
        assert_eq!(
            Action::parse("keys:win+shift+s").unwrap().describe(),
            "Win+Shift+S"
        );
        assert_eq!(
            Action::parse("keys:ctrl+alt+f5").unwrap().describe(),
            "Ctrl+Alt+F5"
        );
        assert_eq!(Action::parse("keys:win+d").unwrap().describe(), "Win+D");
        assert_eq!(Action::parse("keys:tab").unwrap().describe(), "Tab");
        // Codes with no name anywhere print hex, like spec() does.
        assert_eq!(
            Action::parse("keys:ctrl+0xE5").unwrap().describe(),
            "Ctrl+0xE5"
        );
    }

    #[test]
    fn legend_rows_order_and_raw_spec_fallback() {
        let mut map = std::collections::BTreeMap::new();
        map.insert("cross".into(), "mdrv:shot".into());
        map.insert("r2".into(), "keys:ctrl+alt+f5".into());
        map.insert("touchpad".into(), "mdrv:mouse-toggle".into());
        map.insert("share".into(), "mdrv:legend".into());
        map.insert("bogus".into(), "shell:echo hi".into());
        map.insert("r3".into(), "not-a-spec".into());
        let rows = legend_rows(&ChordsCfg::from_table(map));
        let got: Vec<(&str, &str)> = rows.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        // Canonical ALL order (Cross before Create, L2 before R3), the
        // unparseable binding keeps its raw spec, the unknown key goes
        // last.
        assert_eq!(
            got,
            vec![
                ("Cross", "Screenshot"),
                ("Create", "This legend"),
                ("R2", "Ctrl+Alt+F5"),
                ("R3", "not-a-spec"),
                ("Touchpad", "Toggle touchpad mouse"),
                ("bogus", "Run: echo hi"),
            ]
        );
    }

    #[test]
    fn pressed_bits_matches_step_predicate() {
        // PS alone: ALL[12].
        assert_eq!(pressed_bits(&usb_with(true, false), Shape::Usb, 0), 1 << 12);
        // PS + Cross (ALL[1]) + R3 (ALL[11]) in one frame.
        let mut b = usb_with(true, true);
        b[8] |= 0x20; // cross
        assert_eq!(
            pressed_bits(&b, Shape::Usb, 0),
            (1 << 12) | (1 << 1) | (1 << 11)
        );
        // L2 rides the analog threshold exactly like chord_down.
        let mut l2 = usb_with(false, false);
        l2[5] = 0x50;
        assert_eq!(pressed_bits(&l2, Shape::Usb, 0x30), 1 << 8); // ALL[8] = L2
        assert_eq!(pressed_bits(&l2, Shape::Usb, 0x60), 0);
        // Dead frame: nothing held.
        assert_eq!(pressed_bits(&usb_with(false, false), Shape::Usb, 0), 0);
    }
}
