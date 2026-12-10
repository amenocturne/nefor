//! nefor-tui — declarative TUI plugin for nefor.
//!
//! Phase 1 of the rewrite. The crate exposes a small library surface so
//! the engine can be driven from in-process integration tests, and a thin
//! binary wrapper (`main.rs`) for the NCP plugin role. Higher-level
//! widgets land in phases 2–5.

pub mod animation;
pub mod ansi;
pub mod clipboard_image;
pub mod desc;
pub mod engine;
pub mod error;
pub mod fs;
pub mod input;
pub mod input_router;
pub mod instance;
pub mod layout;
pub mod link;
pub mod lua_host;
pub mod markdown;
pub mod mouse;
mod os_operations;
pub mod reconciler;
pub mod render;
pub mod scrollable;
pub mod text_input;
pub mod transport;
pub mod tty;
pub mod view_protocol;
