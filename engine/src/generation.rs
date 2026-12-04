//! Private role dispatch; neither role is selected by the process environment.

mod broker;
mod child;

use std::{env, path::PathBuf};

use anyhow::{ensure, Context, Result};
use nefor::paths::DataDir;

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
            Role::Broker => Some(broker::take_report_file()?),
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
        if let Some(output) = report {
            broker::run(&runtime, &engine_executable, self.args, output)
        } else {
            child::run(&runtime, engine_executable, config_dir, data_dir, argv)
        }
    }
}
