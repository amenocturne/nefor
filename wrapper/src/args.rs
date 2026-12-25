//! The command line of `nefor`.

use std::ffi::OsString;
use std::path::PathBuf;

use clap::error::ErrorKind;
use clap::{Args, CommandFactory as _, Parser, Subcommand};

/// What a person has asked for.
#[derive(Debug)]
pub(crate) struct Launch {
    pub(crate) config: Option<PathBuf>,
    pub(crate) data_dir: Option<PathBuf>,
    pub(crate) log_file: Option<PathBuf>,
    pub(crate) cd: Option<PathBuf>,
    pub(crate) frontend: Frontend,
    /// The arguments for the config.
    pub(crate) argv: Vec<OsString>,
    /// Those of them that also count for later sessions, after `/new` and `/resume`: the model,
    /// the effort and the permission mode.
    choices: Vec<OsString>,
}

impl Launch {
    /// The arguments for the config of another session, a saved or a new one.
    pub(crate) fn args_for_another(&self, resume: Option<String>) -> Vec<OsString> {
        let resume = resume.map(|id| ["--resume".into(), id.into()]);
        let resume = resume.into_iter().flatten();
        resume.chain(self.choices.iter().cloned()).collect()
    }
}

#[derive(Debug)]
pub(crate) enum Frontend {
    Tui,
    Exec(ExecOptions),
    /// Only install the packages of the config.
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
    #[arg(long, global = true, value_parser = ["none", "low", "medium", "high", "xhigh"])]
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
        options: ExecOptions,
        #[command(subcommand)]
        command: Option<ExecCommand>,
    },
}

#[derive(Debug, Args)]
#[group(skip)]
pub(crate) struct ExecOptions {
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

pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Launch, clap::Error> {
    let cli = Cli::try_parse_from(std::iter::once("nefor".into()).chain(args))?;
    if cli.command.is_some() && (cli.prompt.is_some() || cli.prepare_packages) {
        return Err(usage(
            "cannot combine a command with a terminal prompt or --prepare-packages",
        ));
    }
    let mut argv = Vec::new();
    let mut default_mode = "safe";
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
                Some(id) => argv.extend(resume(id)?),
                None if last => argv.push("--last".into()),
                None => argv.push("--picker".into()),
            }
            Frontend::Tui
        }
        Some(Command::Exec { options, command }) => {
            if cli.permission_mode.as_deref() == Some("safe") {
                return Err(usage(
                    "safe mode requires manual approvals; use --permission-mode auto or yolo for exec",
                ));
            }
            default_mode = "auto";
            argv.push("--exec".into());
            let (options, session) = exec(options, command)?;
            argv.extend(session);
            Frontend::Exec(options)
        }
    };

    let mut choices: Vec<OsString> = Vec::new();
    if !matches!(frontend, Frontend::Prepare) {
        let mode = cli.permission_mode.or(Some(default_mode.into()));
        let given = [
            ("--mode", mode),
            ("--model", cli.model),
            ("--effort", cli.effort),
        ];
        for (flag, value) in given {
            choices.extend(
                value
                    .into_iter()
                    .flat_map(|value| [flag.into(), value.into()]),
            );
        }
    }
    argv.extend(choices.iter().cloned());
    if let Some(prompt) = cli.prompt {
        argv.extend(["--prompt".into(), prompt.into()]);
    }
    Ok(Launch {
        config: cli.config,
        data_dir: cli.data_dir,
        log_file: cli.log_file,
        cd: cli.cd,
        frontend,
        argv,
        choices,
    })
}

fn resume(id: String) -> Result<[OsString; 2], clap::Error> {
    if id.trim().is_empty() {
        return Err(usage("expected a nonblank session ID"));
    }
    Ok(["--resume".into(), id.into()])
}

/// The options with the prompt of either form, and the arguments that choose the session.
fn exec(
    mut options: ExecOptions,
    command: Option<ExecCommand>,
) -> Result<(ExecOptions, Vec<OsString>), clap::Error> {
    let mut session = Vec::new();
    if let Some(ExecCommand::Resume { last, values }) = command {
        let mut values = values.into_iter();
        if last {
            // What follows is the prompt.
            session.push("--last".into());
        } else {
            let id = values.next();
            let id = id.ok_or_else(|| usage("exec resume requires ID or --last"))?;
            session.extend(resume(id)?);
        }
        if options.prompt.is_some() || values.len() > 1 {
            return Err(usage("expected exec resume (ID | --last) [PROMPT]"));
        }
        options.prompt = values.next();
    }
    let prompt = options.prompt.as_deref();
    if options.screen && !options.json {
        return Err(usage("--screen requires --json"));
    }
    if prompt.is_some_and(|prompt| prompt.trim().is_empty()) {
        return Err(usage("exec prompt cannot be blank"));
    }
    if options.one_shot && prompt.is_none() {
        return Err(usage("--one-shot requires a nonblank positional prompt"));
    }
    Ok((options, session))
}

#[cfg(test)]
mod tests;
