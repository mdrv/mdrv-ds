//! The on-screen keyboard: a gamepad-first keyboard for typing into
//! whatever the desktop has in focus (a game's chat, a launcher, a
//! login), drawn in a window of its own.
//!
//! Three layers, each usable on its own:
//!
//! - [`layout`]: the keys, page by page: what each shows and what it
//!   types.
//! - [`model`]: the keyboard's state (the page, the uppercase latch, the
//!   backspace that repeats while held, the pad's shortcuts), turning a
//!   press into an [`Effect`] for whoever delivers it.
//!
//! The window, its ring (the pad's D-pad walks the keys as the cells of
//! the kit's `nav`), the pointer's presses and the delivery to the
//! desktop stay with the app.

#![forbid(unsafe_code)]

pub mod layout;
pub mod model;

pub use layout::{Action, Control, Key, Kind, Layout, Output, Page, Row};
pub use model::{Effect, Osk, REPEAT_DELAY, REPEAT_EVERY};
