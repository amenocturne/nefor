//! From the command line to a running session: the directories, the programs beside `nefor`, and
//! what they are run for.

use std::env;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{absolute, Path, PathBuf};
use std::process::ExitCode;

use anyhow::{ensure, Context, Result};

use crate::args::{self, Frontend, Launch};
use crate::engine::{Programs, Stops};
use crate::{exec, log, sessions};

/// Run `nefor` with the arguments of this process.
pub fn launch() -> Result<ExitCode> {
    let launch = match args::parse(env::args_os().skip(1)) {
        Ok(launch) => launch,
        // Help and the version come this way too.
        Err(error) => {
            error.print()?;
            return Ok(ExitCode::from(error.exit_code() as u8));
        }
    };
    if let Some(directory) = &launch.cd {
        if let Err(error) = env::set_current_dir(directory) {
            let directory = directory.display();
            return usage_error(format!("cannot change directory to {directory}: {error}"));
        }
    }
    let (config, data) = match directories(&launch) {
        Ok(directories) => directories,
        Err(error) => return usage_error(format!("{error:#}")),
    };
    let programs = programs(config, data)?;
    close_on_exec()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    tokio::task::LocalSet::new().block_on(&runtime, run(&launch, &programs))
}

async fn run(launch: &Launch, programs: &Programs) -> Result<ExitCode> {
    // Before a control socket is made, so that a signal doesn't leave it behind.
    let stops = Stops::from_signals()?;
    match &launch.frontend {
        Frontend::Tui => {
            let log = log::choose(launch.log_file.as_deref(), &programs.data)?;
            log::write_diagnostics(log.as_deref())?;
            sessions::run(launch, programs, log.as_deref(), stops).await
        }
        Frontend::Prepare => sessions::run(launch, programs, None, stops).await,
        Frontend::Exec(options) => match exec::prepare(options) {
            Ok(controls) => exec::run(launch, programs, options, controls, stops).await,
            Err(error) => usage_error(format!("{error:#}")),
        },
    }
}

fn usage_error(message: String) -> Result<ExitCode> {
    eprintln!("nefor: {message}");
    Ok(ExitCode::from(2))
}

/// Of the config, and of the data.
fn directories(launch: &Launch) -> Result<(PathBuf, PathBuf)> {
    let flag = launch.config.as_deref();
    let config = directory(flag, "NEFOR_CONFIG_DIR", "XDG_CONFIG_HOME", ".config")?;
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

    let flag = launch.data_dir.as_deref();
    let data = directory(flag, "NEFOR_DATA_DIR", "XDG_DATA_HOME", ".local/share")?;
    fs::create_dir_all(&data)
        .with_context(|| format!("creating data directory {}", data.display()))?;
    Ok((config, data.canonicalize()?))
}

fn directory(flag: Option<&Path>, own: &str, xdg: &str, in_home: &str) -> Result<PathBuf> {
    let path = match flag.map(PathBuf::from).or_else(|| path_from_env(own)) {
        Some(path) => path,
        None => path_from_env(xdg)
            .or_else(|| Some(path_from_env("HOME")?.join(in_home)))
            .context("cannot resolve a default directory without HOME")?
            .join("nefor"),
    };
    Ok(absolute(path)?)
}

fn path_from_env(name: &str) -> Option<PathBuf> {
    let value = env::var_os(name).filter(|value| !value.is_empty());
    value.map(PathBuf::from)
}

/// The engine and the Lua executor are installed beside `nefor` itself.
fn programs(config: PathBuf, data: PathBuf) -> Result<Programs> {
    let nefor = env::current_exe()?.canonicalize()?;
    let beside = |name: &str| -> Result<PathBuf> {
        let path = nefor.with_file_name(name);
        ensure!(
            fs::metadata(&path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0),
            "missing or non-executable {}; nefor needs its sibling {name}",
            path.display()
        );
        Ok(path.canonicalize()?)
    };
    Ok(Programs {
        executor: beside("nefor-lua-executor")?,
        engine: beside("nefor-engine")?,
        config,
        data,
        dev_dir: path_from_env("NEFOR_DEV_DIR").map(absolute).transpose()?,
    })
}

/// Programs that are started get nothing but the standard streams. A pipe that the caller of
/// `nefor` left open would otherwise stay open as long as any of them runs.
fn close_on_exec() -> io::Result<()> {
    let open = fs::read_dir("/dev/fd")?.collect::<io::Result<Vec<_>>>()?;
    let numbers = open
        .iter()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok());
    for number in numbers.filter(|number: &libc::c_int| *number > 2) {
        // SAFETY: this only sets a flag. It fails for the descriptor that has listed the
        // directory, which is closed by now.
        unsafe { libc::fcntl(number, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    Ok(())
}
