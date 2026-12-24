//! Declarative native terminal frontend.

pub mod animation;
pub mod ansi;
pub mod clipboard_image;
pub mod desc;
pub mod engine;
pub mod error;
pub mod frame;
pub mod input;
pub mod input_protocol;
pub mod input_router;
pub mod instance;
pub mod layout;
pub mod link;
pub mod markdown;
pub mod mouse;
pub mod reconciler;
pub mod render;
pub mod scrollable;
pub mod text_input;
pub mod tty;
pub mod view_protocol;
pub mod widgets;
pub mod wrap;

mod private_channel;
mod terminal;

pub use private_channel::encode_input;
pub use terminal::run;
