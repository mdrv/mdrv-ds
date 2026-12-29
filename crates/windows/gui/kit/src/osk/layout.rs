//! The keys of the on-screen keyboard: what each one shows and what it
//! types.
//!
//! A layout is pages of rows of keys. Every key is so many keys wide
//! (`units`, one for a letter) and the rows of a page fill the same
//! width, so the grid lines up however wide the window is. The letters
//! page keeps the digits and the common punctuation beside the letters,
//! as a console's keyboard does: one page types most of what a game
//! asks for, and the page key swaps to the symbols for the rest. Every
//! page ends with the same bar: uppercase, the page key, the space, the
//! backspace, the arrows, enter and done.

/// A key that is no character: what it does in the field it types in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Control {
    /// Delete the character before the caret.
    Backspace,
    /// A new line (most fields take it as their submit).
    Enter,
    /// Tab.
    Tab,
    /// Escape.
    Escape,
    /// Move the caret one step left.
    Left,
    /// Move the caret one step right.
    Right,
    /// Move the caret one step up.
    Up,
    /// Move the caret one step down.
    Down,
    /// Delete the character after the caret.
    Delete,
    /// The caret to the start of the line.
    Home,
    /// The caret to the end of the line.
    End,
}

impl Control {
    /// What the key shows.
    pub fn label(self) -> &'static str {
        match self {
            Self::Backspace => "\u{232b}",
            Self::Enter => "enter",
            Self::Tab => "tab",
            Self::Escape => "esc",
            Self::Left => "\u{2190}",
            Self::Right => "\u{2192}",
            Self::Up => "\u{2191}",
            Self::Down => "\u{2193}",
            Self::Delete => "del",
            Self::Home => "home",
            Self::End => "end",
        }
    }
}

/// Something the keyboard does itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    /// Type the letters' other case until pressed again.
    Uppercase,
    /// Show the page at this index of the layout.
    Page(usize),
    /// Close the keyboard: nothing more types.
    Hide,
}

/// What a press types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Output {
    /// A spacer: the gap that centers a shorter row. Nothing types.
    None,
    /// A character: the key types it (a letter its other case under
    /// uppercase).
    Char(char),
    /// The control key, for the field.
    Control(Control),
    /// The action.
    Action(Action),
}

impl Output {
    /// The character, when the key types one.
    pub fn character(self) -> Option<char> {
        match self {
            Self::Char(c) => Some(c),
            _ => None,
        }
    }

    /// The control key, when the key is one.
    pub fn control(self) -> Option<Control> {
        match self {
            Self::Control(k) => Some(k),
            _ => None,
        }
    }

    /// The action, when the key is one.
    pub fn action(self) -> Option<Action> {
        match self {
            Self::Action(a) => Some(a),
            _ => None,
        }
    }
}

/// The look of a key: the keyboard picks its color and weight by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A character, an arrow: a plain key.
    Key,
    /// Uppercase, the page key, backspace, enter, done: a key that stands out.
    Action,
}

/// One key of the keyboard.
#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    /// What the key shows (a letter, a symbol, or an action's word).
    pub label: String,
    /// What a press types.
    pub output: Output,
    /// The key's width in keys: one for a letter, one and a half for
    /// uppercase.
    pub units: f32,
    /// The look of the key.
    pub kind: Kind,
}

impl Key {
    /// A key one key wide.
    pub fn new(label: impl Into<String>, output: Output, kind: Kind) -> Self {
        Self {
            label: label.into(),
            output,
            units: 1.0,
            kind,
        }
    }

    /// The key, this many keys wide.
    pub fn wide(mut self, units: f32) -> Self {
        self.units = units;
        self
    }

    /// A character key.
    pub fn character(c: char) -> Self {
        Self::new(c.to_string(), Output::Char(c), Kind::Key)
    }

    /// A control key.
    pub fn control(c: Control) -> Self {
        Self::new(c.label(), Output::Control(c), Kind::Key)
    }

    /// An action key, showing `label`.
    pub fn action(label: impl Into<String>, a: Action) -> Self {
        Self::new(label, Output::Action(a), Kind::Action)
    }

    /// A spacer of half a key: nothing shows, nothing types.
    pub fn half_space() -> Self {
        Self::new(String::new(), Output::None, Kind::Key).wide(0.5)
    }
}

/// A row of keys.
pub type Row = Vec<Key>;

/// A page of the keyboard.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    /// What the key that leads here shows ("@#", "ABC").
    pub label: String,
    /// The rows, the bar last.
    pub rows: Vec<Row>,
}

/// The pages of the keyboard.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    /// The pages; the first is the one the keyboard opens on.
    pub pages: Vec<Page>,
}

impl Default for Layout {
    fn default() -> Self {
        Self::console()
    }
}

impl Layout {
    /// The console's keyboard: the letters with the digits and the
    /// common punctuation, and a page of symbols; every row eleven keys
    /// wide, four of characters and the bar.
    pub fn console() -> Self {
        let letters = |row: &str| {
            let mut keys: Row = row.chars().map(Key::character).collect();
            // A row that comes up short gets half a gap on each end
            // until it is eleven keys wide: every row of a page fills
            // the same width, so the grid lines up (the symbols page
            // has such rows).
            while keys.iter().map(|k| k.units).sum::<f32>() < 11.0 {
                keys.insert(0, Key::half_space());
                if keys.iter().map(|k| k.units).sum::<f32>() < 11.0 {
                    keys.push(Key::half_space());
                }
            }
            keys
        };
        let bar = |from: usize| {
            let to = 1 - from;
            let to_label = if to == 0 { "ABC" } else { "@#" };
            vec![
                Key::action("shift", Action::Uppercase).wide(1.5),
                Key::action(to_label, Action::Page(to)),
                Key::character(' ').wide(3.0),
                Key::control(Control::Backspace),
                Key::control(Control::Left).wide(0.5),
                Key::control(Control::Right).wide(0.5),
                Key::control(Control::Enter),
                Key::action("Done", Action::Hide).wide(2.5),
            ]
        };
        Self {
            pages: vec![
                Page {
                    label: "ABC".to_owned(),
                    rows: vec![
                        letters("1234567890@"),
                        letters("qwertyuiop#"),
                        letters("asdfghjkl'/"),
                        letters("zxcvbnm-_?!"),
                        bar(0),
                    ],
                },
                Page {
                    label: "@#".to_owned(),
                    rows: vec![
                        letters("1234567890"),
                        letters("@#$%&*-+=()"),
                        letters("\\~`|<>{}[];"),
                        letters(":\"^,.?/_;("),
                        bar(1),
                    ],
                },
            ],
        }
    }

    /// The rows of a page (the first page's when `page` is past the
    /// last).
    pub fn rows(&self, page: usize) -> &[Row] {
        &self
            .pages
            .get(page)
            .or(self.pages.first())
            .map(|p| p.rows.as_slice())
            .unwrap_or(&[])
    }

    /// What the key that leads to `page` shows.
    pub fn page_label(&self, page: usize) -> &str {
        self.pages
            .get(page)
            .map(|p| p.label.as_str())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn widths(layout: &Layout, page: usize) -> Vec<f32> {
        layout
            .rows(page)
            .iter()
            .map(|row| row.iter().map(|key| key.units).sum())
            .collect()
    }

    #[test]
    fn every_row_of_the_console_layout_is_eleven_keys_wide() {
        let layout = Layout::console();
        assert_eq!(layout.pages.len(), 2);
        for page in 0..layout.pages.len() {
            let widths = widths(&layout, page);
            assert_eq!(widths, vec![11.0; 5], "page {page}");
        }
    }

    #[test]
    fn every_page_key_leads_to_the_other_page_and_shows_its_name() {
        let layout = Layout::console();
        for (from, page) in layout.pages.iter().enumerate() {
            let bar = page.rows.last().expect("a bar");
            let key = bar
                .iter()
                .find(|k| matches!(k.output, Output::Action(Action::Page(_))))
                .expect("a page key");
            assert_eq!(
                key.output,
                Output::Action(Action::Page(1 - from)),
                "page {from}"
            );
            assert_eq!(key.label, layout.page_label(1 - from));
        }
    }

    #[test]
    fn every_page_ends_with_the_same_bar_but_for_its_page_key() {
        let layout = Layout::console();
        let bars: Vec<Vec<(String, Output)>> = layout
            .pages
            .iter()
            .map(|page| {
                page.rows
                    .last()
                    .expect("a bar")
                    .iter()
                    .filter(|k| !matches!(k.output, Output::Action(Action::Page(_))))
                    .map(|k| (k.label.clone(), k.output))
                    .collect()
            })
            .collect();
        assert_eq!(bars.len(), layout.pages.len());
        assert_eq!(bars[0].len(), 7);
        for bar in &bars[1..] {
            assert_eq!(bar, &bars[0]);
        }
    }
}
