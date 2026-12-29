//! The keyboard's state and what a press becomes: the page on show, the
//! uppercase latch, the backspace that repeats while it is held, and the
//! pad's shortcuts. Pure: the view draws what this says and a sink
//! delivers what this answers.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::layout::{Action, Control, Layout, Output, Row};
use crate::nav::NavKey;

/// How long a backspace is held before it repeats.
pub const REPEAT_DELAY: Duration = Duration::from_millis(450);

/// How often a held backspace repeats.
pub const REPEAT_EVERY: Duration = Duration::from_millis(60);

/// What a press asks the field to take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// Type the character.
    Char(char),
    /// The control key, for the field.
    Control(Control),
    /// Close the keyboard.
    Hide,
}

/// The keyboard's state.
#[derive(Debug)]
pub struct Osk {
    layout: Arc<Layout>,
    page: usize,
    upper: bool,
    /// When the backspace went down.
    held: Option<Instant>,
    /// When it last repeated.
    repeated_at: Option<Instant>,
}

impl Osk {
    /// A keyboard over `layout`, on its first page, typing lowercase.
    pub fn new(layout: Arc<Layout>) -> Self {
        Self {
            layout,
            page: 0,
            upper: false,
            held: None,
            repeated_at: None,
        }
    }

    /// The layout the keyboard shows.
    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// The page on show.
    pub fn page(&self) -> usize {
        self.page
    }

    /// The rows on show.
    pub fn rows(&self) -> &[Row] {
        self.layout.rows(self.page)
    }

    /// Whether a letter types its other case.
    pub fn uppercase(&self) -> bool {
        self.upper
    }

    /// Shows page `page` (a page past the last changes nothing).
    pub fn set_page(&mut self, page: usize) {
        if page < self.layout.pages.len() {
            self.page = page;
        }
    }

    /// Shows the next page, around.
    pub fn next_page(&mut self) {
        let n = self.layout.pages.len();
        if n > 0 {
            self.page = (self.page + 1) % n;
        }
    }

    /// Types the letters' other case until pressed again; answers the
    /// new state.
    pub fn toggle_uppercase(&mut self) -> bool {
        self.upper = !self.upper;
        self.upper
    }

    /// What `c` types here: a letter its other case under uppercase.
    pub fn case(&self, c: char) -> char {
        if self.upper && c.is_alphabetic() {
            c.to_uppercase().next().unwrap_or(c)
        } else {
            c
        }
    }

    /// A press that is over at once (a pad key, a pointer's click):
    /// answers what it asks the field to take, `None` when it types
    /// nothing or only changed the keyboard (the page, the case).
    pub fn press(&mut self, output: Output) -> Option<Effect> {
        match output {
            Output::None => None,
            Output::Char(c) => Some(Effect::Char(self.case(c))),
            Output::Control(k) => Some(Effect::Control(k)),
            Output::Action(Action::Uppercase) => {
                self.toggle_uppercase();
                None
            }
            Output::Action(Action::Page(page)) => {
                self.set_page(page);
                None
            }
            Output::Action(Action::Hide) => {
                self.reset();
                Some(Effect::Hide)
            }
        }
    }

    /// A press that stays down until [`release`](Self::release): the
    /// backspace repeats meanwhile (a touch, a key that says when it
    /// went up). Other keys type once, as [`press`](Self::press) does.
    pub fn hold(&mut self, output: Output, now: Instant) -> Option<Effect> {
        let effect = self.press(output);
        if matches!(output, Output::Control(Control::Backspace)) {
            self.held = Some(now);
            self.repeated_at = None;
        }
        effect
    }

    /// The held key went up.
    pub fn release(&mut self) {
        self.held = None;
        self.repeated_at = None;
    }

    /// Time passed: a backspace held for [`REPEAT_DELAY`] repeats every
    /// [`REPEAT_EVERY`].
    pub fn tick(&mut self, now: Instant) -> Option<Effect> {
        let held_since = self.held?;
        if now.saturating_duration_since(held_since) < REPEAT_DELAY {
            return None;
        }
        let due = self
            .repeated_at
            .is_none_or(|at| now.saturating_duration_since(at) >= REPEAT_EVERY);
        if !due {
            return None;
        }
        self.repeated_at = Some(now);
        Some(Effect::Control(Control::Backspace))
    }

    /// The keyboard hid or its pad went away: nothing is held and the
    /// letters type lowercase again. The page stays.
    pub fn reset(&mut self) {
        self.held = None;
        self.repeated_at = None;
        self.upper = false;
    }

    /// The pad's shortcuts, for the keys that are not the ring's: L1
    /// turns the page, L2 the case, R1 deletes, Triangle types a space,
    /// and R2, Circle and Options close. Answers what the key asks the
    /// field to take; `None` when it is no shortcut or only changed the
    /// keyboard.
    pub fn shortcut(&mut self, k: NavKey) -> Option<Effect> {
        match k {
            NavKey::L1 => {
                self.next_page();
                None
            }
            NavKey::L2 => {
                self.toggle_uppercase();
                None
            }
            NavKey::R1 => self.press(Output::Control(Control::Backspace)),
            NavKey::Triangle => self.press(Output::Char(' ')),
            NavKey::R2 | NavKey::Circle | NavKey::Options => {
                self.press(Output::Action(Action::Hide))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn osk() -> Osk {
        Osk::new(Arc::new(Layout::console()))
    }

    fn at(ms: u128) -> Instant {
        Instant::now() + Duration::from_millis(ms as u64)
    }

    #[test]
    fn a_letter_types_its_other_case_under_uppercase() {
        let mut osk = osk();
        assert_eq!(osk.press(Output::Char('a')), Some(Effect::Char('a')));
        assert!(osk.toggle_uppercase());
        assert_eq!(osk.press(Output::Char('a')), Some(Effect::Char('A')));
        assert_eq!(osk.press(Output::Char('1')), Some(Effect::Char('1')));
        assert_eq!(osk.press(Output::Char('?')), Some(Effect::Char('?')));
        assert!(!osk.toggle_uppercase());
        assert_eq!(osk.press(Output::Char('z')), Some(Effect::Char('z')));
    }

    #[test]
    fn pages_turn_over_the_layout() {
        let mut osk = osk();
        assert_eq!(osk.page(), 0);
        osk.next_page();
        assert_eq!(osk.page(), 1);
        osk.next_page();
        assert_eq!(osk.page(), 0);
        osk.set_page(9);
        assert_eq!(osk.page(), 0, "a page past the last changes nothing");
        assert_eq!(
            osk.press(Output::Action(Action::Page(1))),
            None,
            "the page key only changes the keyboard"
        );
        assert_eq!(osk.page(), 1);
        assert_eq!(osk.rows().len(), 5);
    }

    #[test]
    fn the_shortcuts_match_the_pad_and_nothing_jams() {
        let mut osk = osk();
        let now = Instant::now();
        assert_eq!(osk.shortcut(NavKey::L1), None);
        assert_eq!(osk.page(), 1, "L1 turns the page");
        assert_eq!(osk.shortcut(NavKey::L2), None);
        assert!(osk.uppercase(), "L2 turns the case");
        assert_eq!(
            osk.shortcut(NavKey::R1),
            Some(Effect::Control(Control::Backspace))
        );
        assert_eq!(
            osk.press(Output::Char('a'),),
            Some(Effect::Char('A')),
            "a backspace from the pad is over at once: the next key types"
        );
        assert_eq!(osk.shortcut(NavKey::Triangle), Some(Effect::Char(' ')));
        assert_eq!(osk.shortcut(NavKey::Square), None);
        assert_eq!(osk.shortcut(NavKey::Up), None);
        assert_eq!(osk.shortcut(NavKey::R2), Some(Effect::Hide));
        assert!(!osk.uppercase(), "hiding types lowercase again");
        assert_eq!(osk.page(), 1, "the page stays");
        assert_eq!(osk.shortcut(NavKey::Circle), Some(Effect::Hide));
        assert_eq!(osk.shortcut(NavKey::Options), Some(Effect::Hide));
    }

    #[test]
    fn a_held_backspace_repeats_after_its_delay() {
        let mut osk = osk();
        let t0 = Instant::now();
        assert_eq!(
            osk.hold(Output::Control(Control::Backspace), t0),
            Some(Effect::Control(Control::Backspace))
        );
        assert_eq!(osk.tick(at(100)), None, "too soon");
        assert_eq!(osk.tick(at(449)), None);
        assert_eq!(osk.tick(at(450)), Some(Effect::Control(Control::Backspace)));
        assert_eq!(osk.tick(at(509)), None, "before its period");
        assert_eq!(osk.tick(at(510)), Some(Effect::Control(Control::Backspace)));
        osk.release();
        assert_eq!(osk.tick(at(2_000)), None, "released: nothing repeats");
    }

    #[test]
    fn only_the_backspace_is_held() {
        let mut osk = osk();
        let t0 = Instant::now();
        assert_eq!(osk.hold(Output::Char('a'), t0), Some(Effect::Char('a')));
        assert_eq!(osk.tick(at(1_000)), None, "a letter types once");
        assert_eq!(
            osk.hold(Output::Control(Control::Enter), t0),
            Some(Effect::Control(Control::Enter))
        );
        assert_eq!(osk.tick(at(2_000)), None);
    }

    #[test]
    fn hide_resets_the_case_and_what_is_held() {
        let mut osk = osk();
        let t0 = Instant::now();
        osk.toggle_uppercase();
        osk.hold(Output::Control(Control::Backspace), t0);
        assert_eq!(osk.press(Output::Action(Action::Hide)), Some(Effect::Hide));
        assert!(!osk.uppercase());
        assert_eq!(osk.tick(at(5_000)), None);
        assert_eq!(osk.press(Output::None), None);
    }
}
