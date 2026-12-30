//! `nefor`, the command a person starts. It runs one engine for each session, and a config talks
//! to it over a socket:
//!
//! - In a terminal, `sessions` shows what the config sends and tells it what the person does.
//! - `nefor exec` is for scripts: `exec` prints answers or events, and reads controls.
//!
//! `args` reads the command line, `launch` finds the directories and programs, `engine` starts
//! and stops an engine, and `log` says where trouble is written while the screen is in use.

mod args;
mod engine;
mod exec;
mod launch;
mod log;
mod sessions;

pub use launch::{launch, LaunchError};
