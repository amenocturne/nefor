//! The Lua executor: it runs a config, `init.lua`, as the client of the engine.

mod engine_client;
mod log_entry;
pub mod lua;
pub mod paths;

use std::path::PathBuf;

use tokio::net::UnixStream;

pub use lua::config::ConfigError;
use paths::DataDir;

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("lost the engine: {0}")]
    Engine(#[from] std::io::Error),
}

/// Run `init` with the engine at the other end of `socket`. Returns when the
/// config has exited or the engine has closed the socket.
pub async fn run(
    socket: UnixStream,
    init: PathBuf,
    argv: Vec<String>,
    data_dir: DataDir,
) -> Result<(), RunError> {
    let (engine, told, carry_messages) = engine_client::connect(socket);
    let (done, config_ended) = tokio::sync::oneshot::channel();
    let runtime = tokio::runtime::Handle::current();
    // A thread of its own, and nobody waits for it: when the engine is gone,
    // the executor ends also if Lua is stuck in a call. Tokio would wait for
    // a blocking task.
    std::thread::Builder::new()
        .name("lua-owner".into())
        .spawn(move || {
            let _runtime = runtime.enter();
            let _ = done.send(lua::owner::run(&init, &argv, data_dir, engine, told));
        })?;
    tokio::select! {
        result = carry_messages => Ok(result?),
        result = config_ended => match result {
            Ok(result) => Ok(result?),
            Err(_) => Err(std::io::Error::other("the Lua thread panicked").into()),
        },
    }
}
