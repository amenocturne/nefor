//! Private role dispatch; neither role is selected by the process environment.

mod broker;

use nefor_launch::launch::{self, CHILD};

use std::env;

use anyhow::{ensure, Context, Result};
use nefor_lua_executor::paths::DataDir;

const BROKER: &str = "--private-generation-v1";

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
        let mut args = launch::private_args();
        let role = match args.next().as_deref().and_then(|arg| arg.to_str()) {
            Some(BROKER) => Role::Broker,
            Some(CHILD) => Role::Child,
            _ => return Ok(None),
        };
        let args = launch::utf8_args(args)?;
        Ok(Some(Self { role, args }))
    }

    pub(crate) fn run(self) -> Result<i32> {
        let [revision, inputs @ ..] = self.args.as_slice() else {
            anyhow::bail!("expected private revision, config dir, data dir and --");
        };
        let (inputs, argv) = launch::Inputs::parse(inputs)?;
        ensure!(
            matches_revision(revision),
            "private launch revision does not match this engine"
        );

        let report = match self.role {
            Role::Broker => Some(broker::take_report_file()?),
            Role::Child => None,
        };

        // The selected paths are also visible to Lua's native subprocesses.
        // SAFETY: this entry runs before creating the runtime or any threads.
        unsafe {
            launch::export_paths(inputs.config, inputs.data);
        }
        let data_dir = DataDir::new(inputs.data.to_path_buf());
        let log_cli = crate::cli::Cli {
            config: None,
            data_dir: None,
            log_file: None,
            command: None,
        };
        nefor_launch::log::init(&crate::config::resolve_log_destination(&log_cli, &data_dir))?;
        let engine_executable = env::current_exe()?.canonicalize()?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        if let Some(output) = report {
            let mut command = vec![
                engine_executable
                    .to_str()
                    .context("non-UTF-8 engine executable")?
                    .into(),
                CHILD.into(),
            ];
            command.extend(self.args);
            broker::run_command(&runtime, command, output)
        } else {
            nefor_lua_executor::child::run(
                nefor_lua_executor::lua::executor_child::run,
                &runtime,
                engine_executable,
                inputs.config,
                data_dir,
                argv,
            )
        }
    }
}

fn matches_revision(revision: &str) -> bool {
    let version = nefor_launch::version::FULL_VERSION;
    matches!(revision.len(), 40 | 64)
        && revision
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && (version == revision || version.ends_with(&format!("-g{revision}")))
}
