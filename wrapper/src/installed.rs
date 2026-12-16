//! The public `nefor`. Every launch runs the engine with the Lua executor;
//! there is no other route to a Lua host.
use crate::supervisor::{supervise, LaunchArgs, MatchedArtifacts};
use anyhow::{ensure, Context, Result};
use std::{env, fs, os::unix::fs::PermissionsExt, path::PathBuf, process::ExitCode};

const ENGINE: &str = "nefor-engine";
const EXECUTOR: &str = "nefor-lua-executor";
pub fn launch_installed() -> Result<ExitCode> {
    let cli = match crate::args::parse(env::args_os().skip(1).collect()) {
        Ok(cli) => cli,
        Err(err) => {
            err.print()?;
            return Ok(ExitCode::from(err.exit_code() as u8));
        }
    };
    if let Some(dir) = cli.cd {
        if let Err(err) = env::set_current_dir(&dir) {
            eprintln!("nefor: cannot change directory to {}: {err}", dir.display());
            return Ok(2.into());
        }
    }
    let (config, data) = match paths(cli.config, cli.data_dir) {
        Ok(paths) => paths,
        Err(err) => {
            eprintln!("nefor: {err:#}");
            return Ok(2.into());
        }
    };
    // SAFETY: publish the same resolved path to the screen before starting any threads.
    unsafe { env::set_var("NEFOR_DATA_DIR", &data) };
    let launcher = env::current_exe()?.canonicalize()?;
    let bin = launcher
        .parent()
        .context("missing launcher directory")?
        .to_path_buf();
    if let Some(log) = cli.log_file {
        let log = absolute(log)?;
        // SAFETY: no runtime or threads have been started yet.
        unsafe { env::set_var("NEFOR_LOG_FILE", log) };
    }
    let executable = |name: &str| -> Result<PathBuf> {
        let path = bin.join(name);
        ensure!(
            fs::metadata(&path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0),
            "missing or non-executable {}; nefor needs its sibling {name}",
            path.display()
        );
        Ok(path.canonicalize()?)
    };
    let executor = executable(EXECUTOR)?;
    let engine = executable(ENGINE)?;
    let dev_dir = env::var_os("NEFOR_DEV_DIR")
        .filter(|value| !value.is_empty())
        .map(|value| absolute(value.into()))
        .transpose()?;
    let artifacts = MatchedArtifacts {
        executor: &executor,
        engine: &engine,
        config: &config,
        data: &data,
        dev_dir: dev_dir.as_deref(),
    };
    let args = LaunchArgs {
        initial: &cli.argv,
        overrides: &cli.overrides,
    };
    supervise(artifacts, &cli.frontend, args)
}
fn paths(config: Option<PathBuf>, data: Option<PathBuf>) -> Result<(PathBuf, PathBuf)> {
    let config = resolve(config, "NEFOR_CONFIG_DIR", "XDG_CONFIG_HOME", ".config")?;
    let init = config.join("init.lua");
    ensure!(
        init.is_file(),
        "no init.lua found at {}. Set NEFOR_CONFIG_DIR or pass --config <DIR> pointing at a \
         directory that contains init.lua. See README for install instructions.",
        init.display()
    );
    let config = config
        .canonicalize()
        .with_context(|| format!("resolving config directory {}", config.display()))?;
    let data = resolve(data, "NEFOR_DATA_DIR", "XDG_DATA_HOME", ".local/share")?;
    fs::create_dir_all(&data)
        .with_context(|| format!("creating data directory {}", data.display()))?;
    let data = data.canonicalize()?;
    Ok((config, data))
}
fn resolve(flag: Option<PathBuf>, env_key: &str, xdg: &str, fallback: &str) -> Result<PathBuf> {
    let non_empty = |key: &str| {
        env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let path = match flag.or_else(|| non_empty(env_key)) {
        Some(path) => path,
        None => non_empty(xdg)
            .or_else(|| non_empty("HOME").map(|home| home.join(fallback)))
            .context("cannot resolve a default directory without HOME")?
            .join("nefor"),
    };
    absolute(path)
}

fn absolute(path: PathBuf) -> Result<PathBuf> {
    Ok(if path.is_absolute() {
        path
    } else {
        env::current_dir()?.join(path)
    })
}
