//! Historical in-process Lua reducer tests. The native binary never links this harness.

extern crate nefor_tui as native;
extern crate self as nefor_tui;

pub use native::clipboard_image;
pub use native::{
    animation, ansi, input, input_router, instance, layout, link, mouse, reconciler, render,
    scrollable, text_input,
};

#[path = "legacy/desc.rs"]
mod desc;
#[path = "legacy/engine.rs"]
pub mod engine;
#[path = "legacy/error.rs"]
mod error;
#[path = "legacy/fs.rs"]
mod fs;
#[path = "legacy/lua_host.rs"]
mod lua_host;
#[path = "legacy/os_operations.rs"]
mod os_operations;
#[path = "legacy/transport.rs"]
mod transport;

#[path = "legacy/animation_test.rs"]
mod animation_test;
#[path = "legacy/chat.rs"]
mod chat;
#[path = "legacy/chat_smoke.rs"]
mod chat_smoke;
#[path = "legacy/engine_test.rs"]
mod engine_test;
#[path = "legacy/pump.rs"]
mod pump;
#[path = "legacy/scrollable_test.rs"]
mod scrollable_test;
#[path = "legacy/snapshot_test.rs"]
mod snapshot_test;
#[path = "legacy/text_input_test.rs"]
mod text_input_test;
