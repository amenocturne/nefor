//! Private launcher entry; neither role is selected by the process environment.

use std::{
    env,
    fs::File,
    io::{self, Write},
    num::NonZeroUsize,
    os::fd::{AsFd, AsRawFd},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{ensure, Context, Result};
use nefor::{
    lua::executor::{ExecutorConfig, LuaExecutorEnd},
    ncp::BrokerShared,
    paths::DataDir,
    private_executor,
};
use nefor_protocol::{
    private_executor::{Drain, ExecutorWait},
    PluginName,
};

const BROKER: &str = "--private-generation-v1";
const CHILD: &str = "--private-executor-child-v1";

pub(crate) struct Entry {
    role: Role,
    // revision, config dir, data dir, --, then opaque Lua argv
    args: Vec<String>,
}

enum Role {
    Broker,
    Child,
}

impl Entry {
    pub(crate) fn detect() -> Result<Option<Self>> {
        let mut args = env::args_os().skip(1);
        let role = match args.next().as_deref().and_then(|arg| arg.to_str()) {
            Some(BROKER) => Role::Broker,
            Some(CHILD) => Role::Child,
            _ => return Ok(None),
        };
        let args = args
            .map(|arg| arg.into_string().ok().context("non-UTF-8 private argv"))
            .collect::<Result<Vec<_>>>()?;
        Ok(Some(Self { role, args }))
    }

    pub(crate) fn run(self) -> Result<i32> {
        let [revision, config, data, separator, argv @ ..] = self.args.as_slice() else {
            anyhow::bail!("expected private revision, config dir, data dir and --");
        };
        ensure!(separator == "--", "expected private argv separator");
        let version = env!("NEFOR_FULL_VERSION");
        ensure!(
            matches!(revision.len(), 40 | 64)
                && revision
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                && (version == revision || version.ends_with(&format!("-g{revision}"))),
            "private launch revision does not match this engine"
        );
        let config_dir = PathBuf::from(config);
        let data_dir = DataDir::new(PathBuf::from(data));
        ensure!(
            config_dir.is_absolute() && data_dir.as_path().is_absolute(),
            "private launch requires absolute config and data directories"
        );
        let report = match self.role {
            Role::Broker => Some(take_report_file()?),
            Role::Child => None,
        };

        // The selected paths are also visible to Lua's native subprocesses.
        // SAFETY: this entry runs before creating the runtime or any threads.
        unsafe {
            env::set_var("NEFOR_CONFIG_DIR", &config_dir);
            env::set_var("NEFOR_DATA_DIR", data_dir.as_path());
        }
        let log_cli = crate::cli::Cli {
            config: None,
            data_dir: None,
            log_file: None,
            command: None,
        };
        crate::log::init(&crate::config::resolve_log_destination(&log_cli, &data_dir))?;
        let engine_executable = env::current_exe()?.canonicalize()?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        if let Some(mut output) = report {
            let mut command = vec![
                engine_executable
                    .to_str()
                    .context("non-UTF-8 engine executable")?
                    .into(),
                CHILD.into(),
            ];
            command.extend(self.args);
            let report = runtime.block_on(private_executor::run(
                Arc::new(Mutex::new(BrokerShared::new())),
                PluginName::new("config-lua")?,
                command,
                Duration::from_secs(30),
            ));
            let status = report.status();
            // A cutoff can return with unaccounted peers; do not make that
            // result usable by the staging reader's wait-only recovery rule.
            ensure!(
                status.drain == Drain::Completed && status.wait != ExecutorWait::Unknown,
                "private generation teardown unconfirmed: {report:?}"
            );
            let mut line = serde_json::to_vec(&status)?;
            line.push(b'\n');
            output
                .write_all(&line)
                .context("publishing private generation status")?;
            Ok(status.confirmed_shutdown().unwrap_or(1))
        } else {
            let end = runtime.block_on(private_executor::run_child(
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
    }
}

fn take_report_file() -> Result<File> {
    let fd = io::stdin().as_fd().try_clone_to_owned()?;
    // SAFETY: fd is live and F_GETFL takes no extra argument.
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    if flags == -1 {
        return Err(io::Error::last_os_error().into());
    }
    let report = File::from(fd);
    ensure!(
        flags & libc::O_ACCMODE == libc::O_WRONLY
            && report.metadata()?.is_file()
            && report.metadata()?.len() == 0,
        "private generation requires a fresh write-only report file on stdin"
    );
    // Keep only the close-on-exec copy; the report isn't Lua or plugin stdin.
    let null = File::open("/dev/null")?;
    // SAFETY: stdin has not been used and both descriptors are live.
    if unsafe { libc::dup2(null.as_raw_fd(), libc::STDIN_FILENO) } == -1 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(report)
}
