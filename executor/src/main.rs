//! Run a Lua configuration as the initial bus process:
//!
//! ```text
//! nefor-engine nefor-lua-executor <config folder> <data folder> [arguments for init.lua]
//! ```

#[cfg(unix)]
use nefor_lua_executor::lua::{executor::ExecutorConfig, executor_child, LuaError};

#[cfg(unix)]
fn run() -> anyhow::Result<i32> {
    use anyhow::ensure;
    use nefor_lua_executor::paths::DataDir;
    use std::path::Path;

    let args = std::env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string()
                .map_err(|_| anyhow::anyhow!("non-UTF-8 argument"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let [config, data, argv @ ..] = args.as_slice() else {
        anyhow::bail!("expected a config folder and a data folder");
    };
    let (config, data) = (Path::new(config), Path::new(data));
    ensure!(
        config.is_absolute() && data.is_absolute(),
        "expected absolute config and data directories"
    );
    // SAFETY: no runtime or threads have been started.
    unsafe {
        std::env::set_var("NEFOR_CONFIG_DIR", config);
        std::env::set_var("NEFOR_DATA_DIR", data);
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .try_init()
        .map_err(anyhow::Error::from_boxed)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(executor_child::run_composition(
        config.join("init.lua"),
        argv.to_vec(),
        ExecutorConfig {
            data_dir: DataDir::new(data.to_path_buf()),
            engine_executable: std::env::current_exe()?.with_file_name("nefor-engine"),
        },
    ))?;
    Ok(0)
}

#[cfg(unix)]
fn main() -> anyhow::Result<()> {
    let code = match run() {
        // The same status as a config that finds a mistake in itself and exits.
        Err(error)
            if matches!(
                error.downcast_ref(),
                Some(LuaError::InitLuaRead(_) | LuaError::InitLuaExec { .. })
            ) =>
        {
            eprintln!("nefor: {error}");
            2
        }
        result => result?,
    };
    std::process::exit(code);
}

#[cfg(not(unix))]
fn main() {
    eprintln!("the private executor requires Unix");
    std::process::exit(1);
}
