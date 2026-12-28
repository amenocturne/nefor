//! The terminal program: draws what a config describes, and tells it about keys, clicks and
//! what is typed.
//!
//! - `terminal` runs it: the loop, the real terminal (`tty`) and the clipboard image.
//! - [`screen`] knows what is shown and what an event does to it.
//! - `protocol` is what goes between it and the config, one JSON object per line.
//! - `widget` is the tree a view is made of, and `widgets` how each kind looks and behaves.
//! - `frame`, `wrap` and `letters` are about cells, rows and characters.

pub mod screen;

mod clipboard_image;
mod frame;
mod keys;
mod layout;
mod letters;
mod protocol;
mod style;
mod terminal;
mod tty;
mod widget;
mod widgets;
mod wrap;

pub use terminal::run;
