//! Declarative native terminal frontend.

pub mod ansi;
pub mod clipboard_image;
pub mod desc;
pub mod engine;
pub mod error;
pub mod find;
pub mod frame;
pub mod input_protocol;
pub mod instance;
pub mod key;
pub mod layout;
pub mod link;
pub mod mouse;
pub mod reconciler;
pub mod render;
pub mod tty;
pub mod view_protocol;
pub mod widgets;
pub mod wrap;

mod terminal;

pub use input_protocol::encode_input;
pub use terminal::run;
