use clap::{error::ErrorKind, Args, CommandFactory, Parser, Subcommand};
use std::{ffi::OsString, path::PathBuf};

#[derive(Debug)]
pub(crate) struct Launch {
    pub(crate) config: Option<PathBuf>,
    pub(crate) data_dir: Option<PathBuf>,
    pub(crate) log_file: Option<PathBuf>,
    pub(crate) cd: Option<PathBuf>,
    pub(crate) frontend: Frontend,
    pub(crate) argv: Vec<OsString>,
    /// Launch choices every engine this process starts gets, including the
    /// ones after `/new` and `/resume`; changes made inside a session stay there.
    pub(crate) overrides: Vec<OsString>,
}

#[derive(Debug)]
pub(crate) enum Frontend {
    Tui,
    Exec(Exec),
    Prepare,
}

#[derive(Parser)]
#[command(name = "nefor", version = env!("NEFOR_FULL_VERSION"), propagate_version = true, about = "Open the terminal interface or run headless")]
struct Cli {
    /// Directory containing init.lua
    #[arg(long, global = true, value_name = "DIR")]
    config: Option<PathBuf>,
    #[arg(long, global = true, value_name = "DIR")]
    data_dir: Option<PathBuf>,
    /// Send terminal session logs to this file
    #[arg(long, global = true)]
    log_file: Option<PathBuf>,
    /// Set the working directory
    #[arg(short = 'C', long, global = true, value_name = "DIR")]
    cd: Option<PathBuf>,
    #[arg(short, long, global = true, value_name = "[provider/]model", value_parser = model)]
    model: Option<String>,
    #[arg(long, global = true, value_parser = ["low", "medium", "high", "xhigh"])]
    effort: Option<String>,
    /// Defaults to safe in the terminal and auto in exec
    #[arg(long, global = true, value_parser = ["safe", "auto", "yolo"])]
    permission_mode: Option<String>,
    /// Install missing packages without starting a session
    #[arg(long, conflicts_with_all = ["prompt", "model", "effort", "permission_mode"])]
    prepare_packages: bool,
    #[command(subcommand)]
    command: Option<Command>,
    prompt: Option<String>,
}

fn model(value: &str) -> Result<String, String> {
    if value.splitn(2, '/').any(|s| s.trim().is_empty()) {
        return Err("expected [provider/]model".into());
    }
    Ok(value.into())
}

#[derive(Subcommand)]
enum Command {
    /// Resume by ID, use --last, or choose from the session picker
    Resume {
        #[arg(conflicts_with = "last")]
        id: Option<String>,
        #[arg(long)]
        last: bool,
    },
    /// Read JSON lines from stdin until stopped, even after EOF
    Exec {
        #[command(flatten)]
        opts: Exec,
        #[command(subcommand)]
        command: Option<ExecCommand>,
    },
}

#[derive(Debug, Args)]
#[group(skip)]
pub(crate) struct Exec {
    /// Print events as JSON lines instead of completed answers
    #[arg(long, global = true)]
    pub(crate) json: bool,
    /// With --json, also print what a terminal would show
    #[arg(long, global = true)]
    pub(crate) screen: bool,
    /// Replace FILE with the last completed answer
    #[arg(short = 'o', long, global = true, value_name = "FILE")]
    pub(crate) output_last_message: Option<PathBuf>,
    /// Listen on a local socket instead of reading stdin
    #[arg(long, global = true, value_name = "PATH")]
    pub(crate) control_socket: Option<PathBuf>,
    /// Exit when the required initial prompt finishes; stdin is not read
    #[arg(long, global = true)]
    pub(crate) one_shot: bool,
    pub(crate) prompt: Option<String>,
}

#[derive(Subcommand)]
enum ExecCommand {
    /// Resume a session by ID or use the latest session
    #[command(override_usage = "nefor exec resume [OPTIONS] (ID | --last) [PROMPT]")]
    Resume {
        #[arg(long)]
        last: bool,
        #[arg(value_name = "ID_OR_PROMPT", num_args = 0..=2)]
        values: Vec<String>,
    },
}

fn usage(message: &str) -> clap::Error {
    Cli::command().error(ErrorKind::ArgumentConflict, message)
}

fn resume(argv: &mut Vec<OsString>, id: String) -> Result<(), clap::Error> {
    if id.trim().is_empty() {
        return Err(usage("expected a nonblank session ID"));
    }
    argv.extend(["--resume".into(), id.into()]);
    Ok(())
}

pub(crate) fn parse(args: Vec<OsString>) -> Result<Launch, clap::Error> {
    let cli = Cli::try_parse_from(std::iter::once(OsString::from("nefor")).chain(args))?;
    if cli.command.is_some() && (cli.prompt.is_some() || cli.prepare_packages) {
        return Err(usage(
            "cannot combine a command with a terminal prompt or --prepare-packages",
        ));
    }
    let mut argv = Vec::new();
    let frontend = match cli.command {
        None if cli.prepare_packages => {
            argv.push("--prepare-packages".into());
            Frontend::Prepare
        }
        None => {
            if matches!(cli.prompt.as_deref(), Some("run" | "login" | "logout")) {
                return Err(usage("unknown command; use exec to run headless"));
            }
            Frontend::Tui
        }
        Some(Command::Resume { id, last }) => {
            match id {
                Some(id) => resume(&mut argv, id)?,
                None => argv.push(if last { "--last" } else { "--picker" }.into()),
            }
            Frontend::Tui
        }
        Some(Command::Exec { mut opts, command }) => {
            if cli.permission_mode.as_deref() == Some("safe") {
                return Err(usage("safe mode requires manual approvals; use --permission-mode auto or yolo for exec"));
            }
            argv.push("--exec".into());
            if let Some(ExecCommand::Resume { last, values }) = command {
                // With --last the first positional is already the prompt.
                let mut values = values.into_iter();
                if last {
                    argv.push("--last".into());
                } else {
                    resume(
                        &mut argv,
                        values
                            .next()
                            .ok_or_else(|| usage("exec resume requires ID or --last"))?,
                    )?;
                }
                if opts.prompt.is_some() || values.len() > 1 {
                    return Err(usage("expected exec resume (ID | --last) [PROMPT]"));
                }
                opts.prompt = values.next();
            }
            if opts.screen && !opts.json {
                return Err(usage("--screen requires --json"));
            }
            if opts.prompt.as_deref().is_some_and(|s| s.trim().is_empty()) {
                return Err(usage("exec prompt cannot be blank"));
            }
            if opts.one_shot && opts.prompt.is_none() {
                return Err(usage("--one-shot requires a nonblank positional prompt"));
            }
            Frontend::Exec(opts)
        }
    };
    let mut overrides = Vec::new();
    if !matches!(frontend, Frontend::Prepare) {
        let default_mode = if matches!(frontend, Frontend::Exec(_)) {
            "auto"
        } else {
            "safe"
        };
        overrides.extend([
            "--mode".into(),
            cli.permission_mode
                .as_deref()
                .unwrap_or(default_mode)
                .into(),
        ]);
        for (flag, value) in [("--model", cli.model), ("--effort", cli.effort)] {
            if let Some(value) = value {
                overrides.extend([flag.into(), value.into()]);
            }
        }
        argv.extend(overrides.iter().cloned());
        if let Some(prompt) = cli.prompt {
            argv.extend(["--prompt".into(), prompt.into()]);
        }
    }
    Ok(Launch {
        config: cli.config,
        data_dir: cli.data_dir,
        log_file: cli.log_file,
        cd: cli.cd,
        frontend,
        argv,
        overrides,
    })
}

#[cfg(test)]
#[path = "args_tests.rs"]
mod tests;
