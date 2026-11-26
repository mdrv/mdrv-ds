//! PS-led chords, Linux mdrv-ds semantics: hold PS, press a bound button,
//! action fires once. The chord button press (and PS in swallow mode) is
//! masked from the consumer until PS is released.

use crate::buttons::{self, Btn, Shape};
use crate::config::ChordsCfg;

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
    (&[], VK_VOLUME_UP, "mdrv:vol-up"),
    (&[], VK_VOLUME_DOWN, "mdrv:vol-down"),
    (&[], VK_VOLUME_MUTE, "mdrv:mute"),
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
            "mdrv:vol-up" => Some(Action::Combo(vec![], VK_VOLUME_UP)),
            "mdrv:vol-down" => Some(Action::Combo(vec![], VK_VOLUME_DOWN)),
            "mdrv:mute" => Some(Action::Combo(vec![], VK_VOLUME_MUTE)),
            "mdrv:play" | "mdrv:play-pause" => Some(Action::Combo(vec![], VK_MEDIA_PLAY_PAUSE)),
            "mdrv:next" => Some(Action::Combo(vec![], VK_MEDIA_NEXT_TRACK)),
            "mdrv:prev" => Some(Action::Combo(vec![], VK_MEDIA_PREV_TRACK)),
            "mdrv:desktop" => Some(Action::Combo(vec![VK_WIN], b'D' as u16)),
            "mdrv:task-view" => Some(Action::Combo(vec![VK_WIN], 0x09)),
            "mdrv:vd-left" => Some(Action::Combo(vec![VK_WIN, VK_CTRL], VK_LEFT)),
            "mdrv:vd-right" => Some(Action::Combo(vec![VK_WIN, VK_CTRL], VK_RIGHT)),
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

pub struct Chord {
    pub button: Btn,
    pub action: Action,
}

pub struct Engine {
    chords: Vec<Chord>,
    fired: Vec<bool>,
}

impl Engine {
    pub fn new(cfg: &ChordsCfg) -> Engine {
        let mut chords = Vec::new();
        for (name, action_str) in &cfg.map {
            let Some(button) = Btn::parse(name) else {
                continue;
            };
            let Some(action) = Action::parse(action_str) else {
                continue;
            };
            chords.push(Chord { button, action });
        }
        let n = chords.len();
        Engine {
            chords,
            fired: vec![false; n],
        }
    }

    pub fn is_empty(&self) -> bool {
        self.chords.is_empty()
    }

    pub fn chords(&self) -> &[Chord] {
        &self.chords
    }

    /// Advance the state machine on one report; returns fired chord actions.
    /// A chord fires once per PS press cycle; it re-arms when PS is released.
    pub fn step(&mut self, buf: &[u8], shape: Shape) -> Vec<(Btn, Action)> {
        let ps_down = buttons::down(buf, shape, Btn::Ps);
        let mut fired = Vec::new();
        for (i, c) in self.chords.iter().enumerate() {
            let down = buttons::down(buf, shape, c.button);
            if ps_down && down && !self.fired[i] {
                self.fired[i] = true;
                fired.push((c.button, c.action.clone()));
            } else if !ps_down && self.fired[i] {
                self.fired[i] = false;
            }
        }
        fired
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
        // Chord fired during this PS press cycle (persists until PS release).
        self.chords
            .iter()
            .enumerate()
            .any(|(i, c)| c.button == button && self.fired[i])
    }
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
    fn rearms_after_ps_release() {
        let mut e = Engine::new(&cfg());
        let down = usb_with(true, true);
        assert_eq!(e.step(&down, Shape::Usb).len(), 1);
        let r3_up = usb_with(true, false);
        assert!(e.step(&r3_up, Shape::Usb).is_empty());
        assert_eq!(e.step(&down, Shape::Usb).len(), 0);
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
        assert_eq!(
            Action::parse("mdrv:vol-up"),
            Some(Action::Combo(vec![], VK_VOLUME_UP))
        );
        assert_eq!(
            Action::parse("mdrv:vd-right"),
            Some(Action::Combo(vec![VK_WIN, VK_CTRL], VK_RIGHT))
        );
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
}
