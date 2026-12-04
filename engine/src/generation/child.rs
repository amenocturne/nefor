//! Select the Lua entry point and configuration for the re-executed child.

use std::{
    num::NonZeroUsize,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use nefor::{
    lua::executor::{ExecutorConfig, LuaExecutorEnd},
    paths::DataDir,
};

pub(super) fn run<F>(
    start: impl FnOnce(PathBuf, Vec<String>, ExecutorConfig) -> F,
    runtime: &tokio::runtime::Runtime,
    engine_executable: PathBuf,
    config_dir: &Path,
    data_dir: DataDir,
    argv: &[String],
) -> Result<i32>
where
    F: std::future::Future<Output = Result<LuaExecutorEnd, nefor::lua::executor_child::ChildError>>,
{
    let end = runtime.block_on(start(
        config_dir.join("init.lua"),
        argv.to_vec(),
        ExecutorConfig {
            data_dir,
            engine_executable,
            append_budget: Duration::from_secs(2),
            delivery_capacity: NonZeroUsize::new(1024).context("delivery capacity")?,
            shutdown_grace: Duration::from_secs(1),
        },
    ))?;
    ensure!(
        matches!(end, LuaExecutorEnd::ShutdownFinished),
        "private executor stopped: {end:?}"
    );
    Ok(0)
}
