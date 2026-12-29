//! Where the pad's input goes. The dashboard keeps a focus of its own: a
//! path into the bands and cells of the screen on show. (The engine's
//! focus stays with the pointer and with text fields; nothing here is a
//! focus stop of its own.) A screen lists its bands as it is built, a
//! key moves the path, and the path names the one control that draws the
//! focus ring.
//!
//! Up and Down move between bands and wrap; Left and Right move between
//! the cells of a band and stop at its ends, except on a control that
//! adjusts: there they change its value. L2 / R2 turn the page when
//! there is one to turn, else change an adjusting control by five steps.
//! L1 / R1 change the tab from anywhere, so the strip itself is never a
//! stop. A screen or a panel whose bands do not fit one page is paged
//! with L2 / R2. A screen's page also scrolls (the wheel, the right
//! stick, and the ring's moves reveal themselves): that is the app's
//! view state, and the stick's keys only take an answer here.
//!
//! [`Model`] is the plain state and every rule, with no signals (they
//! belong to the engine's thread), so it is tested on its own; [`Nav`]
//! keeps one and shows it to the views.

use std::cell::RefCell;
use std::sync::Arc;

use nsh_core::prelude::*;

/// The screens, in strip order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Now,
    Audio,
    Chords,
    Input,
    Pads,
    System,
}

impl Tab {
    pub const ALL: [Tab; 6] = [
        Tab::Now,
        Tab::Audio,
        Tab::Chords,
        Tab::Input,
        Tab::Pads,
        Tab::System,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tab::Now => "Now",
            Tab::Audio => "Audio",
            Tab::Chords => "Chords",
            Tab::Input => "Input",
            Tab::Pads => "Pads",
            Tab::System => "System",
        }
    }

    fn index(self) -> usize {
        Tab::ALL.iter().position(|t| *t == self).unwrap_or(0)
    }
}

/// The panel over the screen. What it holds is in [`Nav::data`]: closures
/// a signal cannot compare, so the signal carries only this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sheet {
    Menu,
    Help,
    Picker,
    Confirm,
    Value,
}

/// Which list a picker shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picker {
    /// What a chord button does.
    Action,
}

/// What the open panel shows and runs.
#[derive(Clone)]
pub enum SheetData {
    Menu,
    Help {
        title: String,
        lines: Vec<String>,
    },
    /// `subject` is the chord button for an action picker and the pad's
    /// identity for a palette or a name.
    Picker {
        kind: Picker,
        subject: String,
    },
    Confirm {
        verb: &'static str,
        subject: String,
        /// A line that says what it means.
        note: String,
        run: Arc<dyn Fn()>,
    },
    Value {
        label: String,
        value: String,
        /// What it is when nothing changed it yet (`None`: no
        /// "Default" row). Pressing the row writes this.
        default: Option<String>,
        /// Saves what was typed and answers the line to show ("" = saved).
        save: Arc<dyn Fn(&str) -> String>,
    },
}

impl SheetData {
    /// The kind of panel this shows as.
    pub fn sheet(&self) -> Sheet {
        match self {
            SheetData::Menu => Sheet::Menu,
            SheetData::Help { .. } => Sheet::Help,
            SheetData::Picker { .. } => Sheet::Picker,
            SheetData::Confirm { .. } => Sheet::Confirm,
            SheetData::Value { .. } => Sheet::Value,
        }
    }
}

/// One key of the pad, as the daemon names it (`dashnav::NavKey::code`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavKey {
    Up,
    Down,
    Left,
    Right,
    Confirm,
    Circle,
    Triangle,
    Square,
    Options,
    Share,
    L1,
    R1,
    L3,
    R3,
    L2,
    R2,
    /// The right stick pushed (the daemon's `su` / `sd` / `sl` / `sr`):
    /// the page scrolls under it, or a window the app drives moves. The
    /// app answers these before it calls [`Model::handle`] (scrolling
    /// moves no ring), so here they change nothing.
    ScrollUp,
    ScrollDown,
    ScrollLeft,
    ScrollRight,
}

impl NavKey {
    /// The key the daemon sent under `code`.
    pub fn parse(code: &str) -> Option<NavKey> {
        Some(match code {
            "u" => NavKey::Up,
            "d" => NavKey::Down,
            "l" => NavKey::Left,
            "r" => NavKey::Right,
            "a" => NavKey::Confirm,
            "b" => NavKey::Circle,
            "y" => NavKey::Triangle,
            "x" => NavKey::Square,
            "start" => NavKey::Options,
            "view" => NavKey::Share,
            "lb" => NavKey::L1,
            "rb" => NavKey::R1,
            "ls" => NavKey::L3,
            "rs" => NavKey::R3,
            "lt" => NavKey::L2,
            "rt" => NavKey::R2,
            "su" => NavKey::ScrollUp,
            "sd" => NavKey::ScrollDown,
            "sl" => NavKey::ScrollLeft,
            "sr" => NavKey::ScrollRight,
            _ => return None,
        })
    }

    /// The key a keyboard press names; `None` for one the dashboard
    /// leaves to the engine. (The actual bindings live in
    /// `ui::bind_keys`.)
    #[cfg(test)]
    fn from_key(name: &str) -> Option<NavKey> {
        Some(match name {
            "up" => NavKey::Up,
            "down" => NavKey::Down,
            "left" => NavKey::Left,
            "right" => NavKey::Right,
            "enter" | "space" => NavKey::Confirm,
            "escape" => NavKey::Circle,
            "tab" => NavKey::Options,
            "shift+tab" => NavKey::R1,
            "pageup" => NavKey::L1,
            "pagedown" => NavKey::R1,
            "[" => NavKey::L2,
            "]" => NavKey::R2,
            "f1" => NavKey::Triangle,
            "home" => NavKey::L3,
            _ => return None,
        })
    }
}

/// Where the focus ring is: the page the moment shows (a screen's or the
/// open panel's), and the band and the cell on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Path {
    pub tab: Tab,
    pub page: usize,
    pub band: usize,
    pub cell: usize,
}

/// One place the ring can be.
#[derive(Clone)]
pub struct CellSpec {
    /// Left and Right on it: `-1` / `1` for one step, `-5` / `5` for a
    /// coarse one.
    pub adjust: Option<Arc<dyn Fn(i32)>>,
    /// Cross on it.
    pub confirm: Option<Arc<dyn Fn()>>,
    /// What it does, for the help panel.
    pub help: String,
}

impl CellSpec {
    /// A place Cross does nothing on (it only takes the ring).
    pub fn plain(help: &str) -> Self {
        Self {
            adjust: None,
            confirm: None,
            help: help.to_owned(),
        }
    }

    /// A place Cross runs `run` on.
    pub fn action(help: impl Into<String>, run: impl Fn() + 'static) -> Self {
        Self {
            adjust: None,
            confirm: Some(Arc::new(run)),
            help: help.into(),
        }
    }

    /// A place Cross runs `run` on, told from the keyboard or the mouse
    /// too.
    pub fn pressable(help: impl Into<String>, run: Arc<dyn Fn()>) -> Self {
        Self {
            adjust: None,
            confirm: Some(run),
            help: help.into(),
        }
    }

    /// A place Left and Right step (`-1` / `1`) and Cross steps up.
    pub fn adjust(help: impl Into<String>, step: impl Fn(i32) + Clone + 'static) -> Self {
        Self {
            adjust: Some(Arc::new(step.clone())),
            confirm: Some(Arc::new(move || step(1))),
            help: help.into(),
        }
    }
}

/// A band of the screen: its cells left to right.
#[derive(Clone)]
pub struct Band {
    pub cells: Vec<CellSpec>,
}

/// What became of a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handled {
    /// Not the dashboard's: the engine may still use it.
    No,
    /// Done inside the navigation.
    Yes,
    /// Circle on the screen's top level: hide the window.
    Hide,
    /// Share: take a screenshot.
    Shot,
    /// Options on a screen: open its menu.
    Menu,
    /// Triangle: open the help.
    Help,
}

/// What a key asked for beyond moving the ring. [`Model`] hands it back
/// instead of running it, so a control may open or close a panel.
#[derive(Clone)]
pub enum Run {
    /// Cross on a cell that takes it.
    Confirm(Arc<dyn Fn()>),
    /// A step on a control that adjusts.
    Adjust(Arc<dyn Fn(i32)>, i32),
}

/// The navigation state and its rules, without signals.
#[derive(Clone)]
pub struct Model {
    pub tab: Tab,
    /// The page the screen is on.
    pub page: usize,
    pub path: Path,
    pub sheet: Option<Sheet>,
    /// The second level of a screen: the item its detail is on (a pad's
    /// identity).
    pub detail: Option<String>,
    /// The page the open panel is on.
    pub sheet_page: usize,
    sheet_pages: usize,
    screen_bands: Vec<Band>,
    sheet_bands: Vec<Band>,
    /// Where the ring was before a panel or a detail opened, to go back
    /// to.
    under: Option<Path>,
    /// Where the ring was on each tab, to come back to.
    focus: Vec<Path>,
    /// How many pages the screen has. A screen is built again for the
    /// page it shows, so only its bands of that page are here; it says
    /// how many there are.
    page_count: usize,
    /// The screen's bands are cleared and not built again yet (a tab
    /// changed, a page turned, a detail opened or closed): the ring
    /// keeps its place until they come.
    pending: bool,
}

impl Default for Model {
    fn default() -> Self {
        Self::new()
    }
}

impl Model {
    pub fn new() -> Self {
        let first = Path {
            tab: Tab::Now,
            page: 0,
            band: 0,
            cell: 0,
        };
        Self {
            tab: Tab::Now,
            page: 0,
            path: first,
            sheet: None,
            detail: None,
            sheet_page: 0,
            sheet_pages: 1,
            screen_bands: Vec::new(),
            sheet_bands: Vec::new(),
            under: None,
            pending: false,
            focus: vec![first; Tab::ALL.len()],
            page_count: 1,
        }
    }

    /// The bands keys move through now: the open panel's, else the
    /// screen's.
    fn bands(&self) -> &[Band] {
        if self.sheet.is_some() {
            &self.sheet_bands
        } else {
            &self.screen_bands
        }
    }

    /// How many pages the moment has: the open panel's, else the
    /// screen's.
    pub fn pages(&self) -> usize {
        if self.sheet.is_some() {
            self.sheet_pages.max(1)
        } else {
            self.page_count.max(1)
        }
    }

    /// The page the moment shows.
    pub fn page_no(&self) -> usize {
        if self.sheet.is_some() {
            self.sheet_page
        } else {
            self.page
        }
    }

    /// The screen on `page` shows these bands and spans `pages` pages.
    /// (A screen is built again for each page.)
    pub fn screen_bands(&mut self, page: usize, bands: Vec<Band>, pages: usize) {
        let fresh = std::mem::take(&mut self.pending);
        self.screen_bands = bands;
        self.page_count = pages.max(1);
        self.page = page;
        self.pending = false;
        self.clamp();
        // The ring comes to rest where it can act: a freshly opened screen
        // whose resting place takes nothing (an unavailable row) moves it
        // to the next band that does. A screen that is rebuilt under a
        // resting ring keeps the ring where the user left it.
        if fresh && self.sheet.is_none() {
            let dead = self.cell().map_or(true, |c| c.confirm.is_none());
            let n = self.screen_bands.len();
            if dead && n > 0 {
                for step in 1..=n {
                    let band = (self.path.band + step) % n;
                    if self.screen_bands[band]
                        .cells
                        .iter()
                        .any(|c| c.confirm.is_some())
                    {
                        self.path.band = band;
                        self.path.cell = 0;
                        break;
                    }
                }
            }
        }
    }

    /// The open panel on `page` shows these bands and spans `pages`
    /// pages.
    pub fn panel_bands(&mut self, page: usize, bands: Vec<Band>, pages: usize) {
        self.sheet_bands = bands;
        self.sheet_pages = pages.max(1);
        self.sheet_page = page;
        self.clamp();
    }

    /// The ring's cell, `None` when nothing is where the ring is.
    pub fn cell(&self) -> Option<&CellSpec> {
        self.bands()
            .get(self.path.band)
            .and_then(|b| b.cells.get(self.path.cell))
    }

    /// The page the ring is on stays one that exists, and the ring a
    /// cell that exists, after the bands moved under it (a pad left, a
    /// screen was paged).
    pub fn clamp(&mut self) {
        if self.pending {
            return;
        }
        let page = self.page_no().min(self.pages() - 1);
        if self.sheet.is_some() {
            self.sheet_page = page;
        } else {
            self.page = page;
        }
        let band = self.path.band.min(self.bands().len().saturating_sub(1));
        let cells = self.bands().get(band).map_or(0, |b| b.cells.len());
        self.path.page = page;
        self.path.band = band;
        self.path.cell = self.path.cell.min(cells.saturating_sub(1));
    }

    /// A press on the strip: the tab changes and its ring comes back.
    /// The screen of the tab is built again and says its bands then.
    pub fn go_tab(&mut self, tab: Tab) {
        if self.sheet.is_some() || tab == self.tab {
            return;
        }
        self.leave_screen(tab);
    }

    fn leave_screen(&mut self, tab: Tab) {
        self.focus[self.tab.index()] = self.path;
        let to = self.focus[tab.index()];
        self.tab = tab;
        self.page = to.page;
        self.path = Path { tab, ..to };
        self.screen_bands.clear();
        self.pending = true;
        self.detail = None;
    }

    /// A press on a cell: the ring goes there (Cross then runs it).
    pub fn focus_on(&mut self, path: Path) {
        self.path = path;
    }

    /// The second level of a screen opens (a pad's actions); it says its
    /// bands when it is built. Circle brings the ring back to the item.
    pub fn open_detail(&mut self, id: String) {
        self.under = Some(self.path);
        self.detail = Some(id);
        self.screen_bands.clear();
        self.pending = true;
        self.path.band = 0;
        self.path.cell = 0;
    }

    /// A panel opens on its first page with the ring on its `band`-th
    /// band (a question starts on Cancel); it says its bands when it is
    /// built.
    pub fn open(&mut self, sheet: Sheet, band: usize) {
        self.under = Some(self.path);
        self.sheet_bands.clear();
        self.sheet_pages = 1;
        self.sheet_page = 0;
        self.sheet = Some(sheet);
        self.path.page = 0;
        self.path.band = band;
        self.path.cell = 0;
    }

    /// Closes the panel. The screen under it kept its bands; the ring
    /// goes back to where it was.
    pub fn close(&mut self) {
        self.sheet = None;
        self.sheet_bands.clear();
        self.sheet_page = 0;
        if let Some(under) = self.under.take() {
            self.path = under;
        }
        self.clamp();
    }

    /// Cross on the ring's cell.
    pub fn confirm(&self) -> Option<Run> {
        self.cell()
            .and_then(|c| c.confirm.clone())
            .map(Run::Confirm)
    }

    pub fn handle(&mut self, k: NavKey) -> (Handled, Option<Run>) {
        let sheet = self.sheet;
        // The panel that takes typing keeps every key for its field but
        // the two that leave it.
        if sheet == Some(Sheet::Value) && !matches!(k, NavKey::Circle | NavKey::Confirm) {
            return (Handled::No, None);
        }
        match k {
            NavKey::Share => return (Handled::Shot, None),
            NavKey::Square | NavKey::R3 => return (Handled::No, None),
            // The stick scrolls the page: the app intercepts these keys
            // before `handle` (see [`NavKey::ScrollUp`]), so here they
            // only take the answer every no-op takes.
            NavKey::ScrollUp | NavKey::ScrollDown | NavKey::ScrollLeft | NavKey::ScrollRight => {
                return (Handled::No, None);
            }
            NavKey::Options if sheet.is_none() => return (Handled::Menu, None),
            NavKey::Options if sheet == Some(Sheet::Menu) => {
                self.close();
                return (Handled::Yes, None);
            }
            NavKey::Triangle if sheet.is_none() => return (Handled::Help, None),
            NavKey::L1 if sheet.is_none() => {
                self.switch_tab(-1);
                return (Handled::Yes, None);
            }
            NavKey::R1 if sheet.is_none() => {
                self.switch_tab(1);
                return (Handled::Yes, None);
            }
            // In a panel the strip and the menu keys are idle: it is
            // answered first.
            NavKey::Options | NavKey::Triangle | NavKey::L1 | NavKey::R1 => {
                return (Handled::Yes, None);
            }
            // Circle: closes the panel, else leaves the detail, else the
            // window hides.
            NavKey::Circle => {
                if sheet.is_some() {
                    self.close();
                    return (Handled::Yes, None);
                }
                if self.detail.take().is_some() {
                    self.screen_bands.clear();
                    self.pending = true;
                    if let Some(under) = self.under.take() {
                        self.path = under;
                    } else {
                        self.path.band = 0;
                        self.path.cell = 0;
                    }
                    return (Handled::Yes, None);
                }
                return (Handled::Hide, None);
            }
            _ => {}
        }
        let run = match k {
            NavKey::Up | NavKey::Down => {
                let n = self.bands().len();
                if n > 0 {
                    let band = if k == NavKey::Up {
                        self.path.band.checked_sub(1).unwrap_or(n - 1)
                    } else {
                        match self.path.band + 1 {
                            next if next < n => next,
                            _ => 0,
                        }
                    };
                    let cells = self.bands()[band].cells.len().max(1);
                    self.path.band = band;
                    self.path.cell = self.path.cell.min(cells - 1);
                }
                None
            }
            NavKey::Left => self.horizontal(-1),
            NavKey::Right => self.horizontal(1),
            NavKey::L2 => self.step(-1),
            NavKey::R2 => self.step(1),
            NavKey::Confirm => self.confirm(),
            NavKey::L3 => {
                self.path.band = 0;
                self.path.cell = 0;
                None
            }
            _ => None,
        };
        (Handled::Yes, run)
    }

    /// Left / Right: a step on a control that adjusts (on a screen; in a
    /// panel every cell is a choice), else a move inside the band.
    fn horizontal(&mut self, dir: i32) -> Option<Run> {
        if self.sheet.is_none() {
            let step = self
                .cell()
                .and_then(|c| c.adjust.clone())
                .map(|f| Run::Adjust(f, dir));
            if step.is_some() {
                return step;
            }
        }
        let n = self
            .bands()
            .get(self.path.band)
            .map_or(0, |b| b.cells.len());
        if n > 1 {
            self.path.cell = if dir < 0 {
                self.path.cell.saturating_sub(1)
            } else {
                (self.path.cell + 1).min(n - 1)
            };
        }
        None
    }

    /// L2 / R2: a page back or on when the moment has more than one page
    /// (the ring on the page's first cell), else five steps on a control
    /// that adjusts. The screen or panel is built again for the page it
    /// shows and says the page's bands then; until then the ring has no
    /// cell to act on.
    fn step(&mut self, dir: i32) -> Option<Run> {
        if self.sheet.is_none() && self.page_count <= 1 {
            let step = self
                .cell()
                .and_then(|c| c.adjust.clone())
                .map(|f| Run::Adjust(f, 5 * dir));
            if step.is_some() {
                return step;
            }
        }
        let last = self.pages() - 1;
        let page = if dir < 0 {
            self.page_no().saturating_sub(1)
        } else {
            (self.page_no() + 1).min(last)
        };
        self.path.page = page;
        self.path.band = 0;
        self.path.cell = 0;
        if self.sheet.is_some() {
            self.sheet_page = page;
            self.sheet_bands.clear();
        } else {
            self.page = page;
            self.screen_bands.clear();
            self.pending = true;
            self.focus[self.tab.index()] = self.path;
        }
        None
    }

    fn switch_tab(&mut self, dir: i32) {
        let n = Tab::ALL.len();
        let next = if dir < 0 {
            self.tab.index().checked_sub(1).unwrap_or(n - 1)
        } else {
            match self.tab.index() + 1 {
                i if i < n => i,
                _ => 0,
            }
        };
        self.leave_screen(Tab::ALL[next]);
    }
}

/// The navigation as the views see it: a [`Model`] and a signal per value
/// a view reads. Screens and panels register their bands after every
/// build; [`Nav::sync`] (the app's tick) carries the model into the
/// signals, so no build writes one.
pub struct Nav {
    model: RefCell<Model>,
    tab: Signal<Tab>,
    page: Signal<usize>,
    path: Signal<Path>,
    sheet: Signal<Option<Sheet>>,
    /// The page the open panel is on.
    sheet_page: Signal<usize>,
    detail: Signal<Option<String>>,
    data: RefCell<Option<SheetData>>,
    /// The cell the pointer is over, if any: `(place, in a panel)`.
    hover: Signal<Option<(Path, bool)>>,
    /// The ref of each band's first row of the screen while it is
    /// built (see [`Self::note_row_ref`]): the app brings the ring's
    /// row into view through it.
    row_refs: RefCell<Vec<ElementRef>>,
}

impl Default for Nav {
    /// The navigation at rest, as [`Self::new`].
    fn default() -> Self {
        Self::new()
    }
}

impl Nav {
    /// Makes the navigation under the current owner (the app's root).
    pub fn new() -> Self {
        let model = Model::new();
        Self {
            tab: signal(model.tab),
            page: signal(model.page),
            path: signal(model.path),
            sheet: signal(model.sheet),
            sheet_page: signal(0),
            detail: signal(model.detail.clone()),
            model: RefCell::new(model),
            data: RefCell::new(None),
            hover: signal(None),
            row_refs: RefCell::new(Vec::new()),
        }
    }

    /// Copies the model's values into the signals (a write of an equal
    /// value notifies no one).
    fn show(&self, m: &Model) {
        self.tab.set(m.tab);
        self.page.set(m.page);
        self.path.set(m.path);
        self.sheet.set(m.sheet);
        self.sheet_page.set(m.sheet_page);
        self.detail.set(m.detail.clone());
    }

    pub fn tab(&self) -> Signal<Tab> {
        self.tab
    }

    pub fn page(&self) -> Signal<usize> {
        self.page
    }

    pub fn path(&self) -> Signal<Path> {
        self.path
    }

    pub fn sheet(&self) -> Signal<Option<Sheet>> {
        self.sheet
    }

    /// The page the open panel is on.
    pub fn sheet_page(&self) -> Signal<usize> {
        self.sheet_page
    }

    pub fn detail(&self) -> Signal<Option<String>> {
        self.detail
    }

    /// What the open panel shows; `None` when none is open.
    pub fn data(&self) -> Option<SheetData> {
        self.data.borrow().clone()
    }

    /// Forgets the bands' row refs; the screen built next notes fresh
    /// ones as its bands register (see [`Ctx::new`] in `widgets`).
    pub fn reset_row_refs(&self) {
        self.row_refs.borrow_mut().clear();
    }

    /// Notes the ref of band `band`'s first row: a key that moves the
    /// ring to the band can then bring the row into view (a band's
    /// rows stand together, so its first speaks for them).
    pub fn note_row_ref(&self, band: usize, r: ElementRef) {
        let mut refs = self.row_refs.borrow_mut();
        if band < refs.len() {
            refs[band] = r;
        } else {
            // The bands register in order, so the fill is never used.
            refs.resize(band + 1, r);
        }
    }

    /// The ref of band `band`'s first row, if the screen noted one.
    pub fn row_ref(&self, band: usize) -> Option<ElementRef> {
        self.row_refs.borrow().get(band).copied()
    }

    /// The screen on `page` shows these bands and spans `pages` pages.
    pub fn set_screen_bands(&self, page: usize, bands: Vec<Band>, pages: usize) {
        self.model.borrow_mut().screen_bands(page, bands, pages);
    }

    /// The open panel on `page` shows these bands and spans `pages`
    /// pages.
    pub fn set_sheet_bands(&self, page: usize, bands: Vec<Band>, pages: usize) {
        self.model.borrow_mut().panel_bands(page, bands, pages);
    }

    /// After a build said its bands: the ring stays on a page and a cell
    /// that exist.
    pub fn sync(&self) {
        let mut model = self.model.borrow_mut();
        model.clamp();
        self.show(&model);
    }

    /// The ring is on this cell of the screen.
    pub fn focused(&self, page: usize, band: usize, cell: usize) -> bool {
        let p = self.path.get();
        self.sheet.get().is_none() && p.page == page && p.band == band && p.cell == cell
    }

    /// The ring is on this cell of the open panel.
    pub fn focused_in_sheet(&self, band: usize, cell: usize) -> bool {
        let p = self.path.get();
        self.sheet.get().is_some() && p.band == band && p.cell == cell
    }

    /// The pointer came over a cell (`in_sheet`: of the open panel).
    pub fn hover(&self, path: Path, in_sheet: bool) {
        self.hover.set(Some((path, in_sheet)));
    }

    pub fn unhover(&self, path: Path) {
        if self.hover.get().is_some_and(|(p, _)| p == path) {
            self.hover.set(None);
        }
    }

    pub fn hovered(&self, path: Path, in_sheet: bool) -> bool {
        self.hover.get() == Some((path, in_sheet))
    }

    /// How many pages the moment has.
    pub fn pages(&self) -> usize {
        self.model.borrow().pages()
    }

    /// The ring's cell and what it takes, `None` when nothing is where
    /// the ring is.
    pub fn cell(&self) -> Option<CellSpec> {
        self.model.borrow().cell().cloned()
    }

    /// A key of the pad (or the keyboard's match for one). What it asked
    /// a control to do is run here, after the move.
    pub fn handle(&self, k: NavKey) -> Handled {
        let (handled, run) = {
            let mut model = self.model.borrow_mut();
            let out = model.handle(k);
            self.show(&model);
            out
        };
        match run {
            Some(Run::Confirm(f)) => f(),
            Some(Run::Adjust(f, d)) => f(d),
            None => {}
        }
        handled
    }

    /// Cross on the ring's cell (a press on the row: the ring goes there
    /// first).
    pub fn confirm(&self) {
        let run = self.model.borrow_mut().confirm();
        if let Some(Run::Confirm(f)) = run {
            f();
        }
    }

    /// The ring goes to a tab (a press on the strip).
    pub fn go_tab(&self, tab: Tab) {
        let mut model = self.model.borrow_mut();
        model.go_tab(tab);
        self.show(&model);
    }

    /// The ring goes to a cell (a press on it).
    pub fn focus_on(&self, path: Path) {
        let mut model = self.model.borrow_mut();
        model.focus_on(path);
        self.show(&model);
    }

    /// The second level of a screen opens.
    pub fn open_detail(&self, id: String) {
        let mut model = self.model.borrow_mut();
        model.open_detail(id);
        self.show(&model);
    }

    /// Opens a panel with the ring on its first band.
    pub fn open(&self, data: SheetData) {
        self.open_at(data, 0);
    }

    /// Opens a panel with the ring on its `band`-th band (a question
    /// starts on Cancel).
    pub fn open_at(&self, data: SheetData, band: usize) {
        let sheet = data.sheet();
        *self.data.borrow_mut() = Some(data);
        let mut model = self.model.borrow_mut();
        model.open(sheet, band);
        self.show(&model);
    }

    pub fn close(&self) {
        *self.data.borrow_mut() = None;
        let mut model = self.model.borrow_mut();
        model.close();
        self.show(&model);
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use super::*;

    /// A screen of two bands on one page: three plain cells, then one
    /// that takes Cross.
    fn screen() -> Model {
        let mut m = Model::new();
        m.screen_bands(
            0,
            vec![
                Band {
                    cells: vec![
                        CellSpec::plain("one"),
                        CellSpec::plain("two"),
                        CellSpec::plain("three"),
                    ],
                },
                Band {
                    cells: vec![CellSpec::action("a", || {})],
                },
            ],
            1,
        );
        m
    }

    /// The screen built again for its second page.
    fn page_two(m: &mut Model) {
        m.screen_bands(
            1,
            vec![Band {
                cells: vec![CellSpec::plain("on page two")],
            }],
            2,
        );
    }

    fn place(m: &Model) -> (usize, usize, usize) {
        (m.path.page, m.path.band, m.path.cell)
    }

    fn key(m: &mut Model, k: NavKey) -> Handled {
        let (handled, run) = m.handle(k);
        assert!(run.is_none(), "nothing to run for {k:?}");
        handled
    }

    #[test]
    fn every_pad_key_has_a_code() {
        for code in [
            "u", "d", "l", "r", "a", "b", "y", "x", "start", "view", "lb", "rb", "ls", "rs", "lt",
            "rt", "su", "sd", "sl", "sr",
        ] {
            assert!(NavKey::parse(code).is_some(), "{code}");
        }
        assert_eq!(NavKey::parse("z"), None);
    }

    #[test]
    fn keys_parse_by_name() {
        assert_eq!(NavKey::from_key("up"), Some(NavKey::Up));
        assert_eq!(NavKey::from_key("["), Some(NavKey::L2));
        assert_eq!(NavKey::from_key("shift+tab"), Some(NavKey::R1));
        assert_eq!(NavKey::from_key("q"), None);
    }
    #[test]
    fn scroll_keys_parse_and_move_nothing() {
        assert_eq!(NavKey::parse("su"), Some(NavKey::ScrollUp));
        assert_eq!(NavKey::parse("sd"), Some(NavKey::ScrollDown));
        assert_eq!(NavKey::parse("sl"), Some(NavKey::ScrollLeft));
        assert_eq!(NavKey::parse("sr"), Some(NavKey::ScrollRight));
        let mut m = screen();
        assert_eq!(key(&mut m, NavKey::ScrollUp), Handled::No);
        assert_eq!(place(&m), (0, 0, 0), "the stick moves no ring");
        assert_eq!(key(&mut m, NavKey::ScrollDown), Handled::No);
        assert_eq!(place(&m), (0, 0, 0));
        assert_eq!(key(&mut m, NavKey::ScrollLeft), Handled::No);
        assert_eq!(place(&m), (0, 0, 0));
        assert_eq!(key(&mut m, NavKey::ScrollRight), Handled::No);
        assert_eq!(place(&m), (0, 0, 0));
    }

    #[test]
    fn up_and_down_wrap_between_bands() {
        let mut m = screen();
        key(&mut m, NavKey::Down);
        assert_eq!(place(&m), (0, 1, 0));
        key(&mut m, NavKey::Down);
        assert_eq!(place(&m), (0, 0, 0), "it wraps");
        key(&mut m, NavKey::Up);
        assert_eq!(place(&m), (0, 1, 0));
    }

    #[test]
    fn left_and_right_move_inside_a_band_and_stop_at_its_ends() {
        let mut m = screen();
        key(&mut m, NavKey::Left);
        assert_eq!(place(&m), (0, 0, 0), "the first cell is the edge");
        key(&mut m, NavKey::Right);
        key(&mut m, NavKey::Right);
        key(&mut m, NavKey::Right);
        assert_eq!(place(&m), (0, 0, 2), "the last cell is the edge");
        key(&mut m, NavKey::Right);
        assert_eq!(place(&m), (0, 0, 2), "it never leaves the band");
    }

    #[test]
    fn down_into_a_short_band_clamps_the_cell() {
        let mut m = screen();
        key(&mut m, NavKey::Right);
        key(&mut m, NavKey::Down);
        assert_eq!(place(&m), (0, 1, 0));
    }

    #[test]
    fn a_fresh_screen_rests_the_ring_where_it_can_act() {
        let mut m = Model::new();
        m.open_detail("p1".to_owned());
        m.screen_bands(
            0,
            vec![
                Band {
                    cells: vec![CellSpec::plain("Player 1")],
                },
                Band {
                    cells: vec![CellSpec::action("Identify", || ())],
                },
            ],
            1,
        );
        assert_eq!(
            place(&m),
            (0, 1, 0),
            "the ring skips a first row that takes nothing"
        );
        let (_, run) = m.handle(NavKey::Confirm);
        assert!(run.is_some(), "Enter acts where the ring rests");
    }

    #[test]
    fn a_rebuilt_screen_keeps_a_ring_parked_on_a_quiet_row() {
        let mut m = Model::new();
        let bands = || -> Vec<Band> {
            vec![
                Band {
                    cells: vec![CellSpec::plain("Player 1")],
                },
                Band {
                    cells: vec![CellSpec::action("Identify", || ())],
                },
            ]
        };
        m.open_detail("p1".to_owned());
        m.screen_bands(0, bands(), 1);
        assert_eq!(place(&m), (0, 1, 0));
        key(&mut m, NavKey::Up);
        assert_eq!(place(&m), (0, 0, 0), "the ring may rest on a quiet row");
        m.screen_bands(0, bands(), 1);
        assert_eq!(
            place(&m),
            (0, 0, 0),
            "a rebuild does not move a ring the user parked"
        );
    }

    #[test]
    fn triggers_turn_the_page_when_nothing_adjusts() {
        let mut m = screen();
        assert_eq!(m.pages(), 1, "a screen that says nothing has one page");
        key(&mut m, NavKey::R2);
        assert_eq!(m.page, 0, "and no page to turn to");

        let mut m = screen();
        m.screen_bands(
            0,
            vec![Band {
                cells: vec![CellSpec::plain("on page one")],
            }],
            2,
        );
        key(&mut m, NavKey::R2);
        assert_eq!(m.page, 1, "R2 turns the page when nothing adjusts");
        assert_eq!(place(&m), (1, 0, 0));
        assert!(
            m.cell().is_none(),
            "until the page is built the ring has nothing to act on"
        );
        assert!(m.handle(NavKey::Confirm).1.is_none());
        page_two(&mut m);
        assert_eq!(
            m.cell().map(|c| c.help.clone()),
            Some("on page two".to_owned())
        );
        key(&mut m, NavKey::R2);
        assert_eq!(m.page, 1, "the last page is the edge");
        key(&mut m, NavKey::L2);
        assert_eq!(m.page, 0);
        m.screen_bands(
            0,
            vec![Band {
                cells: vec![CellSpec::plain("on page one")],
            }],
            2,
        );
        assert_eq!(place(&m), (0, 0, 0));
    }

    #[test]
    fn triggers_step_five_on_a_control_that_adjusts() {
        let mut m = Model::new();
        let steps = Rc::new(RefCell::new(Vec::new()));
        let log = steps.clone();
        m.screen_bands(
            0,
            vec![Band {
                cells: vec![CellSpec::adjust("volume", move |d| {
                    log.borrow_mut().push(d);
                })],
            }],
            1,
        );
        for k in [NavKey::L2, NavKey::Right, NavKey::Confirm, NavKey::R2] {
            let (_, run) = m.handle(k);
            match run {
                Some(Run::Adjust(f, d)) => f(d),
                Some(Run::Confirm(f)) => f(),
                None => panic!("a step was asked for by {k:?}"),
            }
        }
        assert_eq!(*steps.borrow(), vec![-5, 1, 1, 5]);
        assert_eq!(m.page, 0, "no page turn on an adjusting cell");
    }

    #[test]
    fn cross_runs_only_a_cell_that_takes_it() {
        let mut m = Model::new();
        let ran = Rc::new(Cell::new(0));
        let count = ran.clone();
        m.screen_bands(
            0,
            vec![Band {
                cells: vec![
                    CellSpec::plain("cancel"),
                    CellSpec::action("yes", move || count.set(count.get() + 1)),
                ],
            }],
            1,
        );
        let (_, run) = m.handle(NavKey::Right);
        assert!(run.is_none());
        for _ in 0..2 {
            if let Some(Run::Confirm(f)) = m.handle(NavKey::Confirm).1 {
                f();
            }
        }
        assert_eq!(ran.get(), 2);
        m.handle(NavKey::Left);
        assert!(
            m.handle(NavKey::Confirm).1.is_none(),
            "a plain cell takes no Cross"
        );
    }

    #[test]
    fn l3_returns_to_the_first_band() {
        let mut m = screen();
        key(&mut m, NavKey::Right);
        key(&mut m, NavKey::Down);
        key(&mut m, NavKey::L3);
        assert_eq!(place(&m), (0, 0, 0));
    }

    #[test]
    fn circle_closes_a_panel_then_leaves_the_detail_then_hides() {
        let mut m = screen();
        key(&mut m, NavKey::Right);
        key(&mut m, NavKey::Down);
        let before = m.path;
        m.open_detail("pad-a".to_owned());
        key(&mut m, NavKey::Down);
        assert_eq!(key(&mut m, NavKey::Circle), Handled::Yes);
        assert_eq!(m.detail, None);
        assert_eq!(m.path, before, "back on the item in the list");
        assert_eq!(key(&mut m, NavKey::Circle), Handled::Hide);
        m.open(Sheet::Menu, 0);
        assert_eq!(key(&mut m, NavKey::Circle), Handled::Yes);
        assert_eq!(m.sheet, None);
        assert_eq!(m.path, before, "back on the screen's cell");
        m.open(Sheet::Confirm, 1);
        assert_eq!(m.path.band, 1, "a question starts on the band asked for");
        key(&mut m, NavKey::Options);
        assert_eq!(
            m.sheet,
            Some(Sheet::Confirm),
            "Options leaves a panel that is not its menu"
        );
        m.open(Sheet::Menu, 0);
        key(&mut m, NavKey::Options);
        assert_eq!(m.sheet, None, "Options closes its own menu");
    }

    #[test]
    fn a_panel_with_pages_is_turned_by_the_triggers() {
        let mut m = screen();
        m.open(Sheet::Picker, 0);
        m.panel_bands(
            0,
            vec![Band {
                cells: vec![CellSpec::plain("page one")],
            }],
            3,
        );
        key(&mut m, NavKey::R2);
        assert_eq!(m.sheet_page, 1);
        assert!(m.cell().is_none(), "until the page is built");
        m.panel_bands(
            1,
            vec![Band {
                cells: vec![CellSpec::plain("page two")],
            }],
            3,
        );
        assert_eq!(
            m.cell().map(|c| c.help.clone()),
            Some("page two".to_owned())
        );
        key(&mut m, NavKey::R2);
        key(&mut m, NavKey::R2);
        assert_eq!(m.sheet_page, 2, "the last page is the edge");
        assert_eq!(m.page, 0, "the screen under it stays on its page");
        m.close();
        assert_eq!(m.sheet_page, 0, "the next panel starts on its first page");
    }

    #[test]
    fn the_field_of_a_panel_keeps_every_key_but_two() {
        let mut m = screen();
        m.open(Sheet::Value, 0);
        m.panel_bands(
            0,
            vec![Band {
                cells: vec![CellSpec::plain("cancel"), CellSpec::action("save", || {})],
            }],
            1,
        );
        for k in [
            NavKey::Up,
            NavKey::Down,
            NavKey::Left,
            NavKey::Right,
            NavKey::L1,
            NavKey::R1,
            NavKey::L2,
            NavKey::R2,
            NavKey::Triangle,
            NavKey::Options,
            NavKey::L3,
        ] {
            assert_eq!(m.handle(k).0, Handled::No, "{k:?} is the field's");
        }
        assert_eq!(key(&mut m, NavKey::Circle), Handled::Yes);
        assert_eq!(m.sheet, None);
    }

    #[test]
    fn tabs_are_switched_by_the_shoulders_only_on_a_screen() {
        let mut m = screen();
        key(&mut m, NavKey::Right);
        key(&mut m, NavKey::Down);
        key(&mut m, NavKey::R1);
        assert_eq!(m.tab, Tab::Audio);
        assert_eq!(
            place(&m),
            (0, 0, 0),
            "a tab never visited starts at its first cell"
        );
        assert!(
            m.cell().is_none(),
            "the screen of the tab says its bands when it is built"
        );
        key(&mut m, NavKey::L1);
        assert_eq!(m.tab, Tab::Now);
        assert_eq!(place(&m), (0, 1, 0), "back where it was on that tab");
        key(&mut m, NavKey::L1);
        assert_eq!(m.tab, Tab::System, "it wraps round the strip");
        m.open(Sheet::Help, 0);
        key(&mut m, NavKey::R1);
        assert_eq!(m.tab, Tab::System, "in a panel the shoulders do nothing");
    }

    #[test]
    fn a_press_on_the_strip_or_a_row_moves_the_ring() {
        let mut m = screen();
        m.go_tab(Tab::Pads);
        m.go_tab(Tab::Pads);
        assert_eq!(m.tab, Tab::Pads, "a press on the tab shown is nothing");
        assert_eq!(m.path.tab, Tab::Pads, "the path names the tab it is on");
        m.open(Sheet::Help, 0);
        m.go_tab(Tab::Audio);
        assert_eq!(m.tab, Tab::Pads, "the strip is dead while a panel is open");
        m.close();
        m.focus_on(Path {
            tab: Tab::Pads,
            page: 0,
            band: 0,
            cell: 2,
        });
        assert_eq!(m.path.cell, 2);
    }

    #[test]
    fn share_and_the_menu_keys_answer_what_to_do() {
        let mut m = screen();
        assert_eq!(key(&mut m, NavKey::Share), Handled::Shot);
        assert_eq!(key(&mut m, NavKey::Triangle), Handled::Help);
        assert_eq!(key(&mut m, NavKey::Options), Handled::Menu);
        assert_eq!(
            key(&mut m, NavKey::Square),
            Handled::No,
            "PS + Square is a chord"
        );
    }

    #[test]
    fn clamp_keeps_the_ring_on_a_cell_that_exists() {
        let mut m = screen();
        key(&mut m, NavKey::Right);
        key(&mut m, NavKey::Down);
        m.screen_bands(
            0,
            vec![Band {
                cells: vec![CellSpec::plain("only one left")],
            }],
            1,
        );
        assert_eq!(place(&m), (0, 0, 0));
        m.screen_bands(0, Vec::new(), 1);
        assert_eq!(place(&m), (0, 0, 0), "no band at all is no move");
    }
    #[test]
    fn the_ring_waits_for_the_screen_that_comes_back() {
        let list = || {
            vec![
                Band {
                    cells: vec![CellSpec::plain("a")],
                },
                Band {
                    cells: vec![CellSpec::plain("b")],
                },
            ]
        };
        let mut m = Model::new();
        m.screen_bands(0, list(), 1);
        m.path = Path {
            tab: Tab::Pads,
            page: 0,
            band: 1,
            cell: 0,
        };
        m.open_detail("pad-a".to_owned());
        assert!(
            m.cell().is_none(),
            "nothing to press before the detail is built"
        );
        m.clamp();
        assert_eq!(
            m.path,
            Path {
                tab: Tab::Pads,
                page: 0,
                band: 0,
                cell: 0
            },
            "the detail starts at its first cell"
        );
        m.screen_bands(
            0,
            vec![Band {
                cells: vec![CellSpec::plain("detail")],
            }],
            1,
        );
        key(&mut m, NavKey::Circle);
        m.clamp();
        assert_eq!(
            m.path,
            Path {
                tab: Tab::Pads,
                page: 0,
                band: 1,
                cell: 0
            },
            "the list's place survives the tick that runs before the build"
        );
        assert!(m.cell().is_none(), "the detail's cells are gone with it");
        m.screen_bands(0, list(), 1);
        assert_eq!(m.cell().map(|c| c.help.clone()), Some("b".to_owned()));
    }
}
