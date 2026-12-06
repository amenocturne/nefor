//! Command-line interface — clap derive.
//!
//! Two modes:
//!
//! - **Serve mode** — `nefor` (no subcommand). Engine boots, spawns
//!   plugins per `init.lua`, runs the broker until shutdown.
//! - **CLI dispatch mode** — `nefor plugin [<name> [args...]]`. Engine still
//!   boots normally (so the spawn registry populates), then either lists the
//!   plugins that registered a `cli` field or invokes the named plugin's
//!   `cli` function with the leftover argv.
//!
//! `--config` / `--data-dir` are engine flags. `nefor run`
//! enters serve mode with trailing args exposed unchanged to Lua composition
//! code.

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

    /// Dispatch to a plugin's `cli` entry point. With no plugin name, lists
    /// plugins that registered a `cli` field. Trailing args are forwarded
    /// verbatim to the plugin's CLI function.
    Plugin {
        /// Name of the plugin to dispatch to. Omitted → list mode.
        name: Option<String>,

        /// Positional args forwarded to the plugin's `cli` function as a
        /// 1-indexed Lua table. `--` is consumed by clap and not preserved.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

// EngineMode lives in `nefor_lua_executor::lua::mode` so it can be referenced by the
// binding modules (which are part of the lib surface) without having
// `cli` (binary-only) on their import path.
pub(crate) use nefor_lua_executor::lua::mode::EngineMode;

/// Derive the engine mode from a parsed [`Cli`].
pub(crate) fn engine_mode_from_cli(cli: &Cli) -> EngineMode {
    match &cli.command {
        None => EngineMode::Serve,
        Some(Command::Run { .. }) => EngineMode::Serve,
        Some(Command::Plugin { name: None, .. }) => EngineMode::PluginList,
        Some(Command::Plugin {
            name: Some(name),
            args,
        }) => EngineMode::PluginDispatch {
            name: name.clone(),
            args: args.clone(),
        },
    }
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
        assert!(matches!(engine_mode_from_cli(&cli), EngineMode::Serve));
    }

    #[test]
    fn run_subcommand_args_parse_for_serve_mode() {
        let cli = Cli::try_parse_from(["nefor", "run", "--session", "abc123"]).expect("parse ok");
        assert_eq!(
            runtime_argv_from_cli(&cli),
            vec!["--session".to_string(), "abc123".to_string()]
        );
        assert!(matches!(engine_mode_from_cli(&cli), EngineMode::Serve));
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
    fn plugin_with_no_name_is_list_mode() {
        let cli = Cli::try_parse_from(["nefor", "plugin"]).expect("parse ok");
        assert!(matches!(engine_mode_from_cli(&cli), EngineMode::PluginList));
    }

    #[test]
    fn plugin_with_name_and_args_parses() {
        let cli = Cli::try_parse_from(["nefor", "plugin", "foo", "--bar", "baz", "qux"])
            .expect("parse ok");
        match engine_mode_from_cli(&cli) {
            EngineMode::PluginDispatch { name, args } => {
                assert_eq!(name, "foo");
                assert_eq!(args, vec!["--bar", "baz", "qux"]);
            }
            other => panic!("expected PluginDispatch, got {other:?}"),
        }
    }

    #[test]
    fn plugin_short_session_like_arg_is_forwarded() {
        let cli = Cli::try_parse_from(["nefor", "plugin", "example-cli", "-s", "abc123"])
            .expect("parse ok");
        match engine_mode_from_cli(&cli) {
            EngineMode::PluginDispatch { name, args } => {
                assert_eq!(name, "example-cli");
                assert_eq!(args, vec!["-s", "abc123"]);
            }
            other => panic!("expected PluginDispatch, got {other:?}"),
        }
    }

    #[test]
    fn plugin_with_name_no_args_parses() {
        let cli = Cli::try_parse_from(["nefor", "plugin", "foo"]).expect("parse ok");
        match engine_mode_from_cli(&cli) {
            EngineMode::PluginDispatch { name, args } => {
                assert_eq!(name, "foo");
                assert!(args.is_empty());
            }
            other => panic!("expected PluginDispatch, got {other:?}"),
        }
    }

    #[test]
    fn global_flags_work_with_subcommand() {
        let cli = Cli::try_parse_from(["nefor", "--config", "/tmp/foo", "plugin", "x"])
            .expect("parse ok");
        assert_eq!(
            cli.config.as_deref(),
            Some(std::path::Path::new("/tmp/foo"))
        );
        assert!(matches!(
            engine_mode_from_cli(&cli),
            EngineMode::PluginDispatch { .. }
        ));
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
