//! Command-line interface — clap derive.
//!
//! `nefor` (no subcommand) boots, spawns plugins per `init.lua`, and runs
//! the broker until shutdown. `--config` / `--data-dir` are engine flags.
//! `nefor run` does the same with trailing args exposed unchanged to Lua
//! composition code.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

/// Parsed command-line arguments.
#[derive(Debug, Parser)]
#[command(
    name = "nefor",
    // Embedded by build.rs: prefer `git describe --tags --always --dirty`
    // (so tagged builds report `0.1.5`, between-tag builds report
    // `0.1.5-12-gabcdef`, builds with local changes report `…-dirty`).
    // Falls back to CARGO_PKG_VERSION when no git context is available.
    version = nefor_launch::version::FULL_VERSION,
    about = "nefor — Lua-composable agent runtime.",
    long_about = "nefor is a plugin broker for composing agent runtimes. The binary ships voiceless — \
                  providers, harnesses, graph orchestration, personas, UIs, and statusline \
                  content all live in plugins loaded from the user's init.lua.\n\n\
                  Config: $NEFOR_CONFIG_DIR or $XDG_CONFIG_HOME/nefor/ (default ~/.config/nefor/).\n\
                  Data:   $NEFOR_DATA_DIR or $XDG_DATA_HOME/nefor/ (default ~/.local/share/nefor/).\n\
                  Logs: $NEFOR_LOG_FILE or $NEFOR_DATA_DIR/logs/nefor.log; NEFOR_LOG_STDERR selects stderr.\n\
                  CLI flags --config/--data-dir/--log-file override env vars."
)]
pub(crate) struct Cli {
    /// Override the config directory (highest precedence; beats `NEFOR_CONFIG_DIR`).
    #[arg(long, value_name = "DIR", global = true)]
    pub config: Option<PathBuf>,

    /// Override the data directory (highest precedence; beats `NEFOR_DATA_DIR`
    /// and the XDG default `~/.local/share/nefor/`).
    #[arg(long, value_name = "DIR", global = true)]
    pub data_dir: Option<PathBuf>,

    /// Write aggregate engine, plugin, and Lua logs to this exact path
    /// (highest precedence; beats `NEFOR_LOG_FILE`). Ignored when
    /// `NEFOR_LOG_STDERR` is set to a non-empty value.
    #[arg(long, value_name = "PATH", global = true)]
    pub log_file: Option<PathBuf>,

    /// Optional subcommand. When omitted, the engine runs in serve mode
    /// with no Lua argv (boot init.lua, spawn plugins, broker). When
    /// present, see [`Command`].
    #[command(subcommand)]
    pub command: Option<Command>,
}

/// Subcommand selection.
#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Run the engine in serve mode with trailing args passed verbatim
    /// to Lua composition code as `nefor.runtime.argv`.
    Run {
        /// Opaque args owned by init.lua / example agent modules. `--` is not
        /// required because every token after `run` belongs to Lua.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

/// Opaque argv exposed to Lua composition code.
pub(crate) fn runtime_argv_from_cli(cli: &Cli) -> Vec<String> {
    match &cli.command {
        Some(Command::Run { args }) => args.clone(),
        _ => Vec::new(),
    }
}

/// Parse CLI arguments from the current process' `argv`.
pub(crate) fn parse() -> Cli {
    Cli::parse()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn no_subcommand_is_serve_mode() {
        let cli = Cli::try_parse_from(["nefor"]).expect("parse ok");
        assert!(cli.command.is_none());
    }

    #[test]
    fn run_subcommand_args_parse_for_serve_mode() {
        let cli = Cli::try_parse_from(["nefor", "run", "--session", "abc123"]).expect("parse ok");
        assert_eq!(
            runtime_argv_from_cli(&cli),
            vec!["--session".to_string(), "abc123".to_string()]
        );
    }

    #[test]
    fn run_yolo_with_prompt_is_forwarded_verbatim() {
        let cli = Cli::try_parse_from(["nefor", "run", "--yolo", "--prompt", "ship it"])
            .expect("parse ok");
        assert_eq!(
            runtime_argv_from_cli(&cli),
            ["--yolo", "--prompt", "ship it"]
        );
    }

    #[test]
    fn run_yolo_with_session_is_forwarded_verbatim() {
        let cli = Cli::try_parse_from(["nefor", "run", "--session", "abc123", "--yolo"])
            .expect("parse ok");
        assert_eq!(
            runtime_argv_from_cli(&cli),
            ["--session", "abc123", "--yolo"]
        );
    }

    #[test]
    fn global_flags_work_with_subcommand() {
        let cli =
            Cli::try_parse_from(["nefor", "--config", "/tmp/foo", "run", "x"]).expect("parse ok");
        assert_eq!(
            cli.config.as_deref(),
            Some(std::path::Path::new("/tmp/foo"))
        );
        assert_eq!(runtime_argv_from_cli(&cli), ["x"]);
    }

    #[test]
    fn engine_rejects_removed_plugin_subcommand() {
        let err = Cli::try_parse_from(["nefor", "plugin"]).expect_err("parse err");
        assert!(err.to_string().contains("unrecognized subcommand"), "{err}");
    }

    #[test]
    fn engine_rejects_removed_plugin_dir_flag() {
        let err =
            Cli::try_parse_from(["nefor", "--plugin-dir", "/tmp/plugins"]).expect_err("parse err");
        assert!(err.to_string().contains("unexpected argument"), "{err}");
    }

    #[test]
    fn engine_rejects_removed_installation_id_flag() {
        let err = Cli::try_parse_from(["nefor", "--installation-id", "generation"])
            .expect_err("parse err");
        assert!(err.to_string().contains("unexpected argument"), "{err}");
    }

    #[test]
    fn engine_rejects_unowned_session_flag() {
        let err = Cli::try_parse_from(["nefor", "--session", "abc123"]).expect_err("parse err");
        assert!(
            err.to_string().contains("unexpected argument")
                || err.to_string().contains("unrecognized subcommand"),
            "{err}"
        );
    }
}
