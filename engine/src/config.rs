//! Config and data directory resolution.
//!
//! Precedence (highest → lowest):
//! - `--config <DIR>` / `--data-dir <DIR>` CLI flags
//! - `NEFOR_CONFIG_DIR` / `NEFOR_DATA_DIR` environment variables
//! - XDG defaults (`~/.config/nefor/` and `~/.local/share/nefor/`)
//!
//! Resolution is pure: [`resolve_config_from`] / [`resolve_data_from`] take
//! the parsed CLI and an [`EnvReader`]. I/O (reading `init.lua`, creating
//! directories) happens later.

use std::path::PathBuf;

use crate::cli::Cli;
use crate::log::LogDestination;
use nefor::paths::{ConfigDir, DataDir};

/// Typed errors produced during directory resolution.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ConfigError {
    /// Neither a CLI flag, env var, nor a usable XDG root was found.
    #[error("could not determine XDG config directory (is $HOME set?)")]
    NoXdgConfigDir,

    #[error("could not determine XDG data directory (is $HOME set?)")]
    NoXdgDataDir,
}

/// Read-only view of the process environment used by the resolve functions. A
/// trait so unit tests can inject a deterministic env without mutating the
/// real one (which would require `serial_test` for race-free concurrent tests).
pub(crate) trait EnvReader {
    fn get(&self, key: &str) -> Option<String>;
    /// Return the XDG config-home root (`$XDG_CONFIG_HOME` or `~/.config`).
    fn xdg_config_home(&self) -> Option<PathBuf>;
    /// Return the XDG data-home root (`$XDG_DATA_HOME` or `~/.local/share`).
    fn xdg_data_home(&self) -> Option<PathBuf>;
}

/// [`EnvReader`] backed by the real process environment.
pub(crate) struct SystemEnv;

impl EnvReader for SystemEnv {
    fn get(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }
    // Literal XDG on every platform — spec pins `~/.config/nefor/init.lua` as
    // the default. `dirs::config_dir()` would give `~/Library/Application Support`
    // on macOS, which diverges from the Neovim convention.
    fn xdg_config_home(&self) -> Option<PathBuf> {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    }
    fn xdg_data_home(&self) -> Option<PathBuf> {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    }
}

/// Resolve the config directory from CLI args + environment. Pure.
pub(crate) fn resolve_config_from(
    cli: &Cli,
    env: &impl EnvReader,
) -> Result<ConfigDir, ConfigError> {
    if let Some(dir) = &cli.config {
        return Ok(ConfigDir::new(dir.clone()));
    }
    if let Some(raw) = env.get("NEFOR_CONFIG_DIR").filter(|s| !s.is_empty()) {
        return Ok(ConfigDir::new(PathBuf::from(raw)));
    }
    let xdg = env.xdg_config_home().ok_or(ConfigError::NoXdgConfigDir)?;
    Ok(ConfigDir::new(xdg.join("nefor")))
}

/// Resolve the data directory from CLI args + environment. Pure.
pub(crate) fn resolve_data_from(cli: &Cli, env: &impl EnvReader) -> Result<DataDir, ConfigError> {
    if let Some(dir) = &cli.data_dir {
        return Ok(DataDir::new(dir.clone()));
    }
    if let Some(raw) = env.get("NEFOR_DATA_DIR").filter(|s| !s.is_empty()) {
        return Ok(DataDir::new(PathBuf::from(raw)));
    }
    let xdg = env.xdg_data_home().ok_or(ConfigError::NoXdgDataDir)?;
    Ok(DataDir::new(xdg.join("nefor")))
}

/// Resolve the aggregate logging destination. Explicit stderr mode has highest
/// precedence, followed by the CLI file path, the environment file path, and
/// finally `<data-dir>/logs/nefor.log`.
pub(crate) fn resolve_log_destination_from(
    cli: &Cli,
    env: &impl EnvReader,
    data_dir: &DataDir,
) -> LogDestination {
    if env
        .get("NEFOR_LOG_STDERR")
        .is_some_and(|value| !value.is_empty())
    {
        return LogDestination::Stderr;
    }
    if let Some(path) = &cli.log_file {
        return LogDestination::File(path.clone());
    }
    if let Some(raw) = env.get("NEFOR_LOG_FILE").filter(|s| !s.is_empty()) {
        return LogDestination::File(PathBuf::from(raw));
    }
    LogDestination::File(data_dir.as_path().join("logs/nefor.log"))
}

/// Resolve the config directory using the real process environment.
pub(crate) fn resolve_config(cli: &Cli) -> Result<ConfigDir, ConfigError> {
    resolve_config_from(cli, &SystemEnv)
}

/// Resolve the data directory using the real process environment.
pub(crate) fn resolve_data(cli: &Cli) -> Result<DataDir, ConfigError> {
    resolve_data_from(cli, &SystemEnv)
}

/// Resolve the aggregate logging destination using the real process environment.
pub(crate) fn resolve_log_destination(cli: &Cli, data_dir: &DataDir) -> LogDestination {
    resolve_log_destination_from(cli, &SystemEnv, data_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct FakeEnv {
        vars: HashMap<String, String>,
        xdg_config: Option<PathBuf>,
        xdg_data: Option<PathBuf>,
    }

    impl FakeEnv {
        fn new(xdg_config: Option<&str>, xdg_data: Option<&str>) -> Self {
            Self {
                vars: HashMap::new(),
                xdg_config: xdg_config.map(PathBuf::from),
                xdg_data: xdg_data.map(PathBuf::from),
            }
        }
        fn with(mut self, key: &str, val: &str) -> Self {
            self.vars.insert(key.to_string(), val.to_string());
            self
        }
    }

    impl EnvReader for FakeEnv {
        fn get(&self, key: &str) -> Option<String> {
            self.vars.get(key).cloned()
        }
        fn xdg_config_home(&self) -> Option<PathBuf> {
            self.xdg_config.clone()
        }
        fn xdg_data_home(&self) -> Option<PathBuf> {
            self.xdg_data.clone()
        }
    }

    fn cli_bare() -> Cli {
        Cli {
            config: None,
            data_dir: None,
            log_file: None,
            command: None,
        }
    }
    fn cli_with_config(dir: &str) -> Cli {
        Cli {
            config: Some(PathBuf::from(dir)),
            data_dir: None,
            log_file: None,
            command: None,
        }
    }
    fn cli_with_data(dir: &str) -> Cli {
        Cli {
            config: None,
            data_dir: Some(PathBuf::from(dir)),
            log_file: None,
            command: None,
        }
    }

    // --- config dir ---

    #[test]
    fn config_cli_flag_beats_env_and_default() {
        let cli = cli_with_config("/tmp/my-config");
        let env =
            FakeEnv::new(Some("/tmp/u/.config"), None).with("NEFOR_CONFIG_DIR", "/env/config");
        let got = resolve_config_from(&cli, &env).expect("resolve ok");
        assert_eq!(got, ConfigDir::new(PathBuf::from("/tmp/my-config")));
    }

    #[test]
    fn config_env_var_beats_xdg_default() {
        let cli = cli_bare();
        let env =
            FakeEnv::new(Some("/tmp/u/.config"), None).with("NEFOR_CONFIG_DIR", "/env/config");
        let got = resolve_config_from(&cli, &env).expect("resolve ok");
        assert_eq!(got, ConfigDir::new(PathBuf::from("/env/config")));
    }

    #[test]
    fn config_xdg_default_when_no_flag_or_env() {
        let cli = cli_bare();
        let env = FakeEnv::new(Some("/tmp/u/.config"), None);
        let got = resolve_config_from(&cli, &env).expect("resolve ok");
        assert_eq!(got, ConfigDir::new(PathBuf::from("/tmp/u/.config/nefor")));
    }

    #[test]
    fn config_missing_xdg_errors_without_flag_or_env() {
        let cli = cli_bare();
        let env = FakeEnv::new(None, None);
        let err = resolve_config_from(&cli, &env).expect_err("must error");
        assert!(matches!(err, ConfigError::NoXdgConfigDir));
    }

    #[test]
    fn config_cli_flag_ok_without_xdg() {
        let cli = cli_with_config("/tmp/x");
        let env = FakeEnv::new(None, None);
        let got = resolve_config_from(&cli, &env).expect("flag bypasses xdg");
        assert_eq!(got, ConfigDir::new(PathBuf::from("/tmp/x")));
    }

    // --- data dir ---

    #[test]
    fn data_cli_flag_beats_env_and_default() {
        let cli = cli_with_data("/tmp/my-data");
        let env =
            FakeEnv::new(None, Some("/tmp/u/.local/share")).with("NEFOR_DATA_DIR", "/env/data");
        let got = resolve_data_from(&cli, &env).expect("resolve ok");
        assert_eq!(got, DataDir::new(PathBuf::from("/tmp/my-data")));
    }

    #[test]
    fn data_env_var_beats_xdg_default() {
        let cli = cli_bare();
        let env =
            FakeEnv::new(None, Some("/tmp/u/.local/share")).with("NEFOR_DATA_DIR", "/env/data");
        let got = resolve_data_from(&cli, &env).expect("resolve ok");
        assert_eq!(got, DataDir::new(PathBuf::from("/env/data")));
    }

    #[test]
    fn data_xdg_default_when_no_flag_or_env() {
        let cli = cli_bare();
        let env = FakeEnv::new(None, Some("/tmp/u/.local/share"));
        let got = resolve_data_from(&cli, &env).expect("resolve ok");
        assert_eq!(
            got,
            DataDir::new(PathBuf::from("/tmp/u/.local/share/nefor"))
        );
    }

    #[test]
    fn data_missing_xdg_errors_without_flag_or_env() {
        let cli = cli_bare();
        let env = FakeEnv::new(None, None);
        let err = resolve_data_from(&cli, &env).expect_err("must error");
        assert!(matches!(err, ConfigError::NoXdgDataDir));
    }

    #[test]
    fn log_defaults_under_data_dir() {
        let cli = cli_bare();
        let env = FakeEnv::new(None, None);
        let data = DataDir::new(PathBuf::from("/data/root"));
        assert_eq!(
            resolve_log_destination_from(&cli, &env, &data),
            LogDestination::File(PathBuf::from("/data/root/logs/nefor.log"))
        );
    }

    #[test]
    fn log_file_cli_beats_environment_file() {
        let mut cli = cli_bare();
        cli.log_file = Some(PathBuf::from("relative/custom.log"));
        let env = FakeEnv::new(None, None).with("NEFOR_LOG_FILE", "/env/nefor.log");
        let data = DataDir::new(PathBuf::from("/data/root"));
        assert_eq!(
            resolve_log_destination_from(&cli, &env, &data),
            LogDestination::File(PathBuf::from("relative/custom.log"))
        );
    }

    #[test]
    fn log_file_environment_beats_default() {
        let cli = cli_bare();
        let env = FakeEnv::new(None, None).with("NEFOR_LOG_FILE", "/env/nefor.log");
        let data = DataDir::new(PathBuf::from("/data/root"));
        assert_eq!(
            resolve_log_destination_from(&cli, &env, &data),
            LogDestination::File(PathBuf::from("/env/nefor.log"))
        );
    }

    #[test]
    fn stderr_mode_beats_cli_and_environment_file_paths() {
        let mut cli = cli_bare();
        cli.log_file = Some(PathBuf::from("/cli/nefor.log"));
        let env = FakeEnv::new(None, None)
            .with("NEFOR_LOG_FILE", "/env/nefor.log")
            .with("NEFOR_LOG_STDERR", "1");
        let data = DataDir::new(PathBuf::from("/data/root"));
        assert_eq!(
            resolve_log_destination_from(&cli, &env, &data),
            LogDestination::Stderr
        );
    }
}
