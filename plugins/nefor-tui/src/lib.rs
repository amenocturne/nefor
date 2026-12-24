//! The terminal program: draws the views a config describes, and tells it about
//! keys, clicks and drafts. `terminal` holds the loop, `engine` what is on the
//! screen, `widgets` how each kind of widget looks and behaves.

pub mod desc;
pub mod engine;
pub mod error;
pub mod input_protocol;
pub mod key;
pub mod mouse;
pub mod view_protocol;

mod ansi;
mod clipboard_image;
mod find;
mod frame;
mod instance;
mod layout;
mod letters;
mod reconciler;
mod render;
mod terminal;
mod tty;
mod widgets;
mod wrap;

pub use input_protocol::encode_input;
pub use terminal::run;
