//! The public `nefor`. Every launch runs the broker with the Lua executor;
//! there is no other route to a Lua host.
use crate::supervisor::{supervise_headless, supervise_matched, MatchedArtifacts};
use anyhow::{bail, ensure, Context, Result};
use std::{
    env,
    ffi::OsString,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

const ENGINE: &str = "nefor-engine";
const BROKER: &str = "nefor-private-broker";
const EXECUTOR: &str = "nefor-lua-executor";
const TUI: &str = "nefor-tui";

const USAGE: &str = "\
nefor — Lua-composable agent runtime.

Usage: nefor [--config DIR] [--data-dir DIR] [--log-file PATH] [run [ARGS...]]

Every token after `run` belongs to the selected init.lua.

Config: $NEFOR_CONFIG_DIR or $XDG_CONFIG_HOME/nefor/ (default ~/.config/nefor/).
Data:   $NEFOR_DATA_DIR or $XDG_DATA_HOME/nefor/ (default ~/.local/share/nefor/).
Logs:   $NEFOR_LOG_FILE or $NEFOR_DATA_DIR/logs/nefor.log; NEFOR_LOG_STDERR selects stderr.
The flags override the environment.
";

struct Cli {
    config: Option<PathBuf>,
    data: Option<PathBuf>,
    log_file: Option<PathBuf>,
    argv: Vec<String>,
}

enum Parsed {
    Launch(Cli),
    Print(String),
}

fn parse(args: Vec<OsString>) -> Result<Parsed> {
    let mut args = args
        .into_iter()
        .map(|arg| {
            arg.into_string()
                .map_err(|arg| anyhow::anyhow!("non-UTF-8 argument: {arg:?}"))
        })
        .collect::<Result<Vec<_>>>()?
        .into_iter();
    let mut cli = Cli {
        config: None,
        data: None,
        log_file: None,
        argv: Vec::new(),
    };
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => {
                (flag.to_owned(), Some(value.to_owned()))
            }
            _ => (arg.clone(), None),
        };
        let slot = match flag.as_str() {
            "--config" => &mut cli.config,
            "--data-dir" => &mut cli.data,
            "--log-file" => &mut cli.log_file,
            "-h" | "--help" | "help" => return Ok(Parsed::Print(USAGE.to_owned())),
            "-V" | "--version" => {
                return Ok(Parsed::Print(format!(
                    "nefor {}\n",
                    nefor_launch::version::FULL_VERSION
                )))
            }
            "run" => {
                cli.argv = args.collect();
                return Ok(Parsed::Launch(cli));
            }
            _ => bail!("unexpected argument '{arg}'\n\n{USAGE}"),
        };
        let value = match inline {
            Some(value) => value,
            None => args
                .next()
                .with_context(|| format!("{flag} requires a value"))?,
        };
        ensure!(!value.is_empty(), "{flag} requires a nonempty value");
        *slot = Some(PathBuf::from(value));
    }
    Ok(Parsed::Launch(cli))
}

pub fn launch_installed() -> Result<ExitCode> {
    let cli = match parse(env::args_os().skip(1).collect())? {
        Parsed::Print(text) => {
            print!("{text}");
            return Ok(ExitCode::SUCCESS);
        }
        Parsed::Launch(cli) => cli,
    };
    let launcher = env::current_exe()?.canonicalize()?;
    let bin = launcher
        .parent()
        .context("missing launcher directory")?
        .to_path_buf();
    let config = resolve(cli.config, "NEFOR_CONFIG_DIR", "XDG_CONFIG_HOME", ".config")?;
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
    let data = resolve(cli.data, "NEFOR_DATA_DIR", "XDG_DATA_HOME", ".local/share")?;
    fs::create_dir_all(&data)
        .with_context(|| format!("creating data directory {}", data.display()))?;
    let data = data.canonicalize()?;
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
    let (broker, executor, engine) = (
        executable(BROKER)?,
        executable(EXECUTOR)?,
        executable(ENGINE)?,
    );
    let revision = nefor_launch::version::PRIVATE_REVISION;
    ensure!(
        !revision.is_empty(),
        "this nefor build has no exact commit; rebuild it from a Git checkout"
    );
    let dev_dir = env::var_os("NEFOR_DEV_DIR")
        .filter(|value| !value.is_empty())
        .map(|value| absolute(value.into()))
        .transpose()?;
    let runtime = selected_runtime(dev_dir.as_deref(), &data, revision);
    let artifacts = MatchedArtifacts {
        broker: &broker,
        executor: &executor,
        engine: &engine,
        revision,
        config: &config,
        data: &data,
        dev_dir: dev_dir.as_deref(),
    };
    if !wants_terminal(&cli.argv) {
        return supervise_headless(artifacts, &cli.argv);
    }
    let mut frontend = Command::new(executable(TUI)?);
    frontend
        .arg("--script")
        .arg(config.join("chat/init.lua"))
        .arg("--lua-root")
        .arg(runtime.join("lua"))
        .env("NEFOR_CONFIG_DIR", &config)
        .env("NEFOR_DATA_DIR", &data);
    let argv: Vec<OsString> = cli.argv.into_iter().map(OsString::from).collect();
    supervise_matched(artifacts, frontend, &argv)
}

// The terminal frontend is the wrapper's; the config parses and validates the
// same argv. Package preparation, help and the CLI frontend never take the terminal.
fn wants_terminal(argv: &[String]) -> bool {
    if argv == ["--prepare-packages"] || argv.iter().any(|arg| arg == "--help") {
        return false;
    }
    argv.windows(2)
        .rfind(|pair| pair[0] == "--frontend")
        .is_none_or(|pair| pair[1] == "tui")
}

fn selected_runtime(dev_dir: Option<&Path>, data: &Path, revision: &str) -> PathBuf {
    dev_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| data.join(format!("packages/nefor/commit-{revision}")))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontend_uses_the_selected_checkout_or_the_pinned_install() {
        let data = Path::new("/data/nefor");
        let checkout = Path::new("/source/nefor");
        assert_eq!(selected_runtime(Some(checkout), data, "revision"), checkout);
        assert_eq!(
            selected_runtime(None, data, "revision"),
            data.join("packages/nefor/commit-revision")
        );
    }

    fn launch(args: &[&str]) -> Cli {
        match parse(args.iter().map(OsString::from).collect()).unwrap() {
            Parsed::Launch(cli) => cli,
            Parsed::Print(_) => panic!("expected a launch"),
        }
    }

    #[test]
    fn run_tail_belongs_to_lua() {
        let cli = launch(&["--config", "/c", "--data-dir=/d", "run", "--config", "x"]);
        assert_eq!(cli.config, Some("/c".into()));
        assert_eq!(cli.data, Some("/d".into()));
        assert_eq!(cli.argv, ["--config", "x"]);
        assert!(launch(&[]).argv.is_empty());
    }

    #[test]
    fn unknown_shapes_are_errors() {
        for args in [&["plugin"][..], &["--frontend", "cli"], &["--config"]] {
            assert!(parse(args.iter().map(OsString::from).collect()).is_err());
        }
    }

    #[test]
    fn frontend_selection() {
        let argv = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(wants_terminal(&argv(&[])));
        assert!(wants_terminal(&argv(&["--frontend", "tui", "--yolo"])));
        assert!(!wants_terminal(&argv(&[
            "--frontend",
            "cli",
            "--prompt",
            "x"
        ])));
        assert!(!wants_terminal(&argv(&["--prepare-packages"])));
        assert!(!wants_terminal(&argv(&["--help"])));
    }
}
