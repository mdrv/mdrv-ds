//! The dashboard's navigation model and styled building blocks, with no
//! app knowledge: `nav` is the focus the dashboard keeps (the path into
//! the bands and cells of what is on show), `number_input` the
//! draggable number row, `osk` the on-screen keyboard's keys and state,
//! `widgets` the controls of a screen, `sheets` the chrome a panel is
//! drawn with, and `theme` the surface colors both derive from the
//! active theme. What a control does, what a panel shows and how it
//! answers back stay with the app: the kit takes the navigation and the
//! view plumbing, the app the content.

pub mod nav;
pub mod number_input;
pub mod osk;
pub mod sheets;
pub mod theme;
pub mod widgets;
