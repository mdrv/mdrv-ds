//! The chrome a panel is drawn with: the box (`frame`), its `heading`,
//! the `Choice` rows, the `Closer`, and the help, question, value and
//! closed panels. A panel traps the ring: its bands are the moment's
//! until it closes (Circle), and the footer lists its keys. What a
//! panel shows and what its rows run stay with the app: the chrome
//! takes the navigation and the bands, the app the content.

use std::sync::Arc;

use nsh_core::element::input;
use nsh_core::prelude::*;

use crate::nav::{CellSpec, Nav, SheetData};
use crate::widgets::{Bands, Ctx, ERROR, colored, label, themed};

/// The box a panel is: on the body, a step above the cards.
pub fn frame() -> View {
    view()
        .w(px(460.0))
        .flex_col()
        .flex_shrink(0.0)
        .gap(px(8.0))
        .p(px(16.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(themed(|t| t.ring))
        .bg(themed(|t| t.popover))
}

pub fn heading(text: impl Into<SharedString>) -> impl IntoElement {
    let text: SharedString = text.into();
    colored(move || text.clone(), 15.0, themed(|t| t.foreground))
}

/// One choice of a panel: a row of `height` that Cross runs `run` on.
///
/// Build one with [`Choice::new`] and its setters, then [`Choice::mount`]
/// puts its cell in a band and hands back the row.
#[non_exhaustive]
pub struct Choice {
    text: SharedString,
    help: String,
    height: f32,
    run: Arc<dyn Fn()>,
    band: Option<usize>,
}

impl Choice {
    /// A choice with `text` as its name, in a row of the usual height,
    /// doing nothing until the setters say otherwise.
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            help: String::new(),
            height: 44.0,
            run: Arc::new(|| {}),
            band: None,
        }
    }

    /// What the choice does, for the help panel.
    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = help.into();
        self
    }

    /// The row's height, in points (44 by default).
    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    /// What the choice runs (Cross on the row, or a press on it).
    pub fn run(mut self, run: Arc<dyn Fn()>) -> Self {
        self.run = run;
        self
    }

    /// Joins an existing band of `b` instead of starting one of its own
    /// (the default): for the rows a panel shares.
    pub fn band(mut self, band: usize) -> Self {
        self.band = Some(band);
        self
    }

    /// Adds the choice's cell to a band of `b` (a fresh one unless
    /// [`Self::band`] named one) and hands back its row.
    pub fn mount(self, nav: &Arc<Nav>, b: &mut Bands) -> View {
        let Self {
            text,
            help,
            height,
            run,
            band,
        } = self;
        let band = band.unwrap_or_else(|| b.band());
        let ctx = Ctx::in_sheet(nav, b, band, CellSpec::pressable(help, run));
        ctx.shell(true, height)
            .child(label(move || text.clone(), 13.0, false))
    }
}

/// The row that closes a panel: a centered `Close` at the end of it.
///
/// [`Closer::mount`] starts the row's own band and hands the row back.
#[non_exhaustive]
#[derive(Default)]
pub struct Closer;

impl Closer {
    /// A `Close` row.
    pub fn new() -> Self {
        Self
    }

    /// Adds the closer's cell to a fresh band of `b` and hands back its
    /// row.
    pub fn mount(self, nav: &Arc<Nav>, b: &mut Bands) -> View {
        let band = b.band();
        let run: Arc<dyn Fn()> = {
            let nav = nav.clone();
            Arc::new(move || nav.close())
        };
        let ctx = Ctx::in_sheet(
            nav,
            b,
            band,
            CellSpec::pressable("Closes the panel.".to_owned(), run),
        );
        ctx.shell(true, 40.0)
            .justify_center()
            .child(label("Close", 13.0, false))
    }
}

/// The help: what is focused and what the screen holds, then the keys
/// (two pages).
pub fn help(nav: &Arc<Nav>, page: usize) -> AnyElement {
    let Some(SheetData::Help { title, lines }) = nav.data() else {
        return closed(nav);
    };
    let mut b = Bands::new(page);
    let close = Closer::new().mount(nav, &mut b);
    nav.set_sheet_bands(page, b.take(), 2);
    let mut col = frame().child(heading(title.clone()));
    // Page 0: the control and the screen. Page 1: the keys.
    let shown: Vec<&String> = if page == 0 {
        lines.iter().take(3).collect()
    } else {
        lines.iter().skip(3).collect()
    };
    for line in shown {
        col = col.child(label(line.clone(), 13.0, false));
    }
    col.child(close).into_element()
}

/// A question with two ways: Cancel is the ring's place to start on.
pub fn confirm(nav: &Arc<Nav>) -> AnyElement {
    let Some(SheetData::Confirm {
        verb,
        subject,
        note,
        run,
    }) = nav.data()
    else {
        return closed(nav);
    };
    let mut b = Bands::new(0);
    let band = b.band();
    let cancel: Arc<dyn Fn()> = {
        let nav = nav.clone();
        Arc::new(move || nav.close())
    };
    let ctx = Ctx::in_sheet(
        nav,
        &mut b,
        band,
        CellSpec::pressable("Leaves it as it is.".to_owned(), cancel),
    );
    let cancel_row = ctx
        .shell(true, 40.0)
        .flex_1()
        .justify_center()
        .child(label("Cancel", 13.0, false));
    let ctx = Ctx::in_sheet(nav, &mut b, band, CellSpec::pressable(note.clone(), run));
    let go_row = ctx
        .shell(true, 40.0)
        .flex_1()
        .justify_center()
        .child(colored(verb, 13.0, themed(|_| ERROR)));
    nav.set_sheet_bands(0, b.take(), 1);
    frame()
        .child(heading(verb))
        .child(label(note, 13.0, false))
        .child(label(subject, 12.0, true))
        .child(
            view()
                .flex_row()
                .flex_shrink(0.0)
                .gap(px(8.0))
                .child(cancel_row)
                .child(go_row),
        )
        .into_element()
}

/// A line to type (the one text field of the dashboard), a "Default"
/// row when the data names what it came as, and the Save / Cancel
/// band. `report` says what keeping the typed line did.
pub fn value(
    nav: &Arc<Nav>,
    value_input: &ElementRef,
    report: impl Fn(String) + Clone + 'static,
) -> AnyElement {
    let Some(SheetData::Value {
        label: what,
        value,
        default,
        save,
    }) = nav.data()
    else {
        return closed(nav);
    };
    let draft = signal(value);
    let mut b = Bands::new(0);
    let band = b.band();
    // The ring starts on Save (the first cell): Cross and Enter keep what
    // was typed, Circle leaves it as it was.
    let run: Arc<dyn Fn()> = {
        let save = save.clone();
        let nav = nav.clone();
        let draft = draft.clone();
        let report = report.clone();
        Arc::new(move || {
            let msg = save(&draft.get());
            nav.close();
            report(msg);
        })
    };
    let ctx = Ctx::in_sheet(
        nav,
        &mut b,
        band,
        CellSpec::pressable("Keeps what was typed.".to_owned(), run),
    );
    let save_row = ctx
        .shell(true, 40.0)
        .flex_1()
        .justify_center()
        .child(label("Save", 13.0, false));
    let cancel: Arc<dyn Fn()> = {
        let nav = nav.clone();
        Arc::new(move || nav.close())
    };
    let ctx = Ctx::in_sheet(
        nav,
        &mut b,
        band,
        CellSpec::pressable("Leaves it as it was.".to_owned(), cancel),
    );
    let cancel_row = ctx
        .shell(true, 40.0)
        .flex_1()
        .justify_center()
        .child(label("Cancel", 13.0, false));
    // The "Default" row, when the data names one: between the field
    // and the Save / Cancel band, on the band after theirs (the ring
    // never starts there), its press running the same
    // save-close-report as Save with the default string.
    let default_row = default.map(|at: String| {
        let run: Arc<dyn Fn()> = {
            let save = save.clone();
            let nav = nav.clone();
            let report = report.clone();
            Arc::new(move || {
                let msg = save(&at);
                nav.close();
                report(msg);
            })
        };
        let band = b.band();
        let ctx = Ctx::in_sheet(
            nav,
            &mut b,
            band,
            CellSpec::pressable("Writes it as it came.".to_owned(), run),
        );
        ctx.shell(true, 36.0)
            .justify_center()
            .child(label("Default", 13.0, false))
    });
    nav.set_sheet_bands(0, b.take(), 1);
    let typed = draft.clone();
    let mut sheet = frame().child(heading(what)).child(
        view()
            .flex_row()
            .flex_shrink(0.0)
            .items_center()
            .h(px(36.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(themed(|t| t.ring))
            .bg(themed(|t| t.background))
            .child(
                input()
                    .flex_1()
                    .element_ref(value_input)
                    .value(draft)
                    .on_change(move |line: &str| typed.set(line.to_owned())),
            ),
    );
    if let Some(row) = default_row {
        sheet = sheet.child(row);
    }
    sheet
        .child(
            view()
                .flex_row()
                .flex_shrink(0.0)
                .gap(px(8.0))
                .child(cancel_row)
                .child(save_row),
        )
        .into_element()
}

/// The moment between a panel closing and the screen showing again.
pub fn closed(nav: &Arc<Nav>) -> AnyElement {
    let mut b = Bands::new(0);
    let close = Closer::new().mount(nav, &mut b);
    nav.set_sheet_bands(0, b.take(), 1);
    frame()
        .child(heading("Nothing is open"))
        .child(close)
        .into_element()
}
