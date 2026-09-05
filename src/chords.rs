//! PS-led chords, Linux mdrv-ds semantics: hold PS, press a bound button,
//! action fires once. The chord button press (and PS in swallow mode) is
//! masked from the consumer until PS is released.

use crate::buttons::{self, Btn, Shape};
use crate::config::ChordsCfg;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Shell(String),
    MouseToggle,
}

impl Action {
    fn parse(s: &str) -> Option<Action> {
        if let Some(cmd) = s.strip_prefix("shell:") {
            return Some(Action::Shell(cmd.to_string()));
        }
        match s.to_ascii_lowercase().as_str() {
            "mdrv:mouse-toggle" | "mouse:toggle" => Some(Action::MouseToggle),
            _ => None,
        }
    }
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
}
