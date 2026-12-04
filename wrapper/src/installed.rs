use crate::supervisor::{supervise, supervise_matched, ChannelArgument, MatchedArtifacts};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env,
    ffi::{c_int, OsString},
    fs::{self, File},
    io::{self, IsTerminal},
    os::{
        fd::AsRawFd,
        unix::{fs::PermissionsExt, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

const MARKER: &str = ".nefor-private-tui";
const ABI: &[u8] = b"nefor-private-tui/v1\n";
const INSTALLATION: &str = ".nefor-private-install.json";

const BROKER: &str = "nefor-private-broker";
const EXECUTOR: &str = "nefor-private-executor";

// The schema assigns executable roles to fixed names, never to descriptor paths.
#[derive(Deserialize)]
enum Route {
    #[serde(rename = "nefor-private-source/argv-v1")]
    Embedded,
    #[serde(rename = "nefor-private-source/split-v2")]
    Split,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Installation {
    schema: Route,
    commit: String,
    binaries: BTreeMap<String, String>,
    init_sha256: String,
    packages_sha256: String,
    package_host_sha256: String,
    loader_sha256: String,
}

pub fn launch_installed() -> Result<ExitCode> {
    let launcher = env::current_exe()?.canonicalize()?;
    let bin = launcher
        .parent()
        .context("missing installation bin directory")?;
    let engine = bin.join("nefor-engine");
    let mut argv = env::args_os();
    let argv0 = argv.next();
    let tail: Vec<_> = argv.collect();

    if let Some(initial) = stock_tui_tail(&tail) {
        if let Some(stock) = private_installation(bin) {
            let StockInstallation {
                config,
                data,
                runtime,
                install,
                canonical_data,
            } = stock;
            let (config, data, runtime) = match install.schema {
                Route::Embedded => (config, data, runtime),
                Route::Split => {
                    // Reuse the root against which runtime membership was checked.
                    // The retained TUI and every generation use these same paths.
                    let config = config
                        .canonicalize()
                        .context("resolving stock config directory")?;
                    let runtime = selected_runtime(&canonical_data, &install.commit);
                    ensure!(
                        [&config, &canonical_data, &runtime].into_iter().all(|path| lua_search_path(path)),
                        "resolved stock installation paths cannot be used in Lua module search paths"
                    );
                    (config, canonical_data, runtime)
                }
            };
            let frontend = stock_frontend(bin, &config, &data, &runtime);
            return match install.schema {
                Route::Embedded => supervise(
                    Command::new(engine),
                    Some(frontend),
                    ChannelArgument::Installed(initial),
                ),
                Route::Split => supervise_matched(
                    MatchedArtifacts {
                        broker: &bin.join(BROKER),
                        executor: &bin.join(EXECUTOR),
                        legacy: &engine,
                        revision: &install.commit,
                        config: &config,
                        data: &data,
                    },
                    frontend,
                    initial,
                ),
            };
        }
    }
    let mut raw = Command::new(&engine);
    if let Some(argv0) = argv0 {
        raw.arg0(argv0);
    }
    Err(raw.args(tail).exec()).with_context(|| format!("exec {}", engine.display()))
}

// Allow only known equivalents of a fresh stock TUI boot. Clap owns the
// command/redirect syntax and libs.startup owns option parsing and diagnostics;
// unfamiliar shapes must reach them unchanged, not be normalized here.
fn stock_tui_tail(argv: &[OsString]) -> Option<&[OsString]> {
    let Some((command, tail)) = argv.split_first() else {
        return Some(argv);
    };
    if command != "run" {
        return None;
    }
    // A small allowlist, not the startup parser: one frontend, prompt and
    // permission mode, and a session selection, in any order.
    let (mut frontend, mut prompt, mut mode) = (false, false, false);
    let mut session = None;
    let mut rest = tail;
    while let Some((flag, args)) = rest.split_first() {
        rest = match (flag.to_str()?, args) {
            ("--frontend", [tui, rest @ ..]) if !frontend && tui == "tui" => {
                frontend = true;
                rest
            }
            ("--prompt", [text, rest @ ..]) if !prompt && stock_value(text) => {
                prompt = true;
                rest
            }
            ("--resume" | "--session", [id, rest @ ..])
                if stock_value(id)
                    && id.to_str().is_some_and(|id| {
                        !matches!(id, "." | "..") && !id.contains(['/', '\\'])
                    })
                    && session.is_none_or(|selected| selected == id) =>
            {
                session = Some(id);
                rest
            }
            ("--mode", [value, rest @ ..])
                if !mode && matches!(value.to_str(), Some("safe" | "auto" | "yolo")) =>
            {
                mode = true;
                rest
            }
            ("--yolo", rest) if !mode => {
                mode = true;
                rest
            }
            _ => return None,
        };
    }
    Some(tail)
}

fn stock_value(text: &OsString) -> bool {
    // Lua's %S in the stock C locale includes non-ASCII bytes, unlike
    // char::is_whitespace. The engine requires UTF-8 for this trailing arg.
    text.to_str().is_some_and(|text| {
        !text.starts_with("--") && text.bytes().any(|b| !matches!(b, b' ' | b'\t'..=b'\r'))
    })
}

struct StockInstallation {
    config: PathBuf,
    data: PathBuf,
    runtime: PathBuf,
    install: Installation,
    canonical_data: PathBuf,
}

fn private_installation(bin: &Path) -> Option<StockInstallation> {
    // These are composition/source redirects, not data/log redirects. Keep
    // their existing semantics by leaving such launches with the raw engine.
    if [
        "NEFOR_CONFIG_DIR",
        "NEFOR_DEV_DIR",
        "NEFOR_RUNTIME_ROOT",
        "NEFOR_EXECUTABLE_ROOT",
        "NEFOR_EXAMPLE_CHAT_DIR",
        "NEFOR_EXAMPLE_CONFIG_DIR",
        "NEFOR_TUI_LUA_DIR",
        "NEFOR_LUA_DIR",
        "NEFOR_PRIVATE_FRONTEND_CHANNEL",
    ]
    .iter()
    .any(|key| env::var_os(key).is_some_and(|v| !v.is_empty()))
        || !foreground_terminal()
    {
        return None;
    }
    let config = xdg_path("XDG_CONFIG_HOME", ".config")?;
    let data = env::var("NEFOR_DATA_DIR")
        .ok()
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| xdg_path("XDG_DATA_HOME", ".local/share"))?;
    stock_installation(bin, config, data)
}

fn stock_frontend(bin: &Path, config: &Path, data: &Path, runtime: &Path) -> Command {
    let lua = runtime.join("lua");
    // Do not redirect the engine. The TUI consumes the same selected package
    // as the example agent, not a second runtime inferred from the launcher path.
    let mut frontend = Command::new(bin.join("nefor-tui"));
    frontend
        .args(["--private-channel", "--script"])
        .arg(config.join("chat/init.lua"))
        .arg("--lua-root")
        .arg(lua)
        .env("NEFOR_RUNTIME_ROOT", runtime)
        .env("NEFOR_CONFIG_DIR", config)
        .env("NEFOR_DATA_DIR", data);
    frontend
}

fn stock_installation(bin: &Path, config: PathBuf, data: PathBuf) -> Option<StockInstallation> {
    let descriptor = bin.parent()?.join(INSTALLATION);
    let attrs = fs::symlink_metadata(&descriptor).ok()?;
    if !attrs.is_file() || attrs.permissions().mode() & 0o222 != 0 || attrs.len() > 8192 {
        return None;
    }
    let install: Installation = serde_json::from_slice(&fs::read(descriptor).ok()?).ok()?;
    let commit = &install.commit;
    if !matches!(commit.len(), 40 | 64)
        || !commit
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    // Match the M6 user-install resolver, not XDG_DATA_HOME or executable
    // proximity. An absolute HOME alias resolving to this bin is fine.
    let home = PathBuf::from(env::var("HOME").ok()?);
    if !home.is_absolute() || home.join(".local/share/nefor/bin").canonicalize().ok()? != bin {
        return None;
    }
    let installed = bin.parent()?.join("runtime");
    let template = installed.join("examples/nefor-agent");
    let runtime = selected_runtime(&data, commit);
    for path in [&config, &data, &runtime] {
        // These paths form Lua module search patterns in the stock example.
        if !lua_search_path(path) {
            return None;
        }
    }
    if template.canonicalize().ok()? != template
        || !marker_matches(&template)
        || !same_tree(&template, &config).ok()?
        || !matches_digest(&template.join("init.lua"), &install.init_sha256, false)
    {
        return None;
    }
    let packages_path = template.join("config/packages.lua");
    if !matches_digest(&packages_path, &install.packages_sha256, false)
        || !matches_digest(
            &template.join("config/package_host.lua"),
            &install.package_host_sha256,
            false,
        )
    {
        return None;
    }
    let packages = fs::read_to_string(packages_path).ok()?;
    for (prefix, expected) in [
        (
            "local nefor_commit = ",
            format!("local nefor_commit = \"{commit}\" -- installed nefor commit"),
        ),
        (
            "local nefor_layout = ",
            "local nefor_layout = \"user-install\" -- installed executable layout".into(),
        ),
    ] {
        if !packages
            .lines()
            .filter(|line| line.starts_with(prefix))
            .eq([expected.as_str()])
        {
            return None;
        }
    }
    // The pinned bootstrap loader selects the commit checkout below the
    // engine's data root. Cold/missing caches remain the raw engine's job.
    let canonical_data = data.canonicalize().ok()?;
    if runtime.canonicalize().ok()? != selected_runtime(&canonical_data, commit)
        || !matches_digest(
            &data.join(format!(
                "package-loader/commit-{commit}/package-loader/load.lua"
            )),
            &install.loader_sha256,
            false,
        )
        || !same_tree(&installed.join("lua"), &runtime.join("lua")).ok()?
        || !same_tree(&installed.join("mag"), &runtime.join("mag")).ok()?
        || !same_plugin_lua(&installed.join("plugins"), &runtime.join("plugins")).ok()?
        || !runtime.join("plugins/nefor-tui/lua/init.lua").is_file()
        || !runtime.join("lua/core/ncp.lua").is_file()
        || !config.join("chat/commands.lua").is_file()
    {
        return None;
    }
    let required = [
        "nefor-engine",
        "nefor-tui",
        "nefor-connector",
        "tool-gate",
        "basic-tools",
        "git-worktree",
        "mag-plugin",
        "mock-plugin",
        "openai-provider",
        "chatgpt-provider",
    ];
    if !required
        .iter()
        .all(|name| install.binaries.contains_key(*name))
        || !install.binaries.iter().all(|(name, digest)| {
            !name.is_empty()
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && matches_digest(&bin.join(name), digest, true)
        })
    {
        return None;
    }
    if matches!(install.schema, Route::Split) {
        if !config.is_absolute() || !data.is_absolute() {
            return None;
        }
        // Split installs must match the complete inventory, including the
        // launcher itself. Separate role names must also name different bytes.
        let roles = [
            BROKER,
            EXECUTOR,
            "nefor-engine",
            "nefor-tui",
            "nefor-connector",
            "nefor-launcher",
        ];
        let mut digests = std::collections::BTreeSet::new();
        for name in roles {
            if !digests.insert(install.binaries.get(name)?) {
                return None;
            }
        }
        let mut entries = 0;
        for entry in fs::read_dir(bin).ok()? {
            let name = entry.ok()?.file_name();
            if !install.binaries.contains_key(name.to_str()?) {
                return None;
            }
            entries += 1;
        }
        if entries != install.binaries.len() {
            return None;
        }
    }
    Some(StockInstallation {
        config,
        data,
        runtime,
        install,
        canonical_data,
    })
}

fn selected_runtime(data: &Path, commit: &str) -> PathBuf {
    data.join(format!("packages/nefor/commit-{commit}"))
}

fn lua_search_path(path: &Path) -> bool {
    path.to_str().is_some_and(|path| !path.contains([';', '?']))
}

fn matches_digest(path: &Path, expected: &str, executable: bool) -> bool {
    (|| -> io::Result<bool> {
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_file() || (executable && meta.permissions().mode() & 0o111 == 0) {
            return Ok(false);
        }
        let mut hash = Sha256::new();
        io::copy(&mut File::open(path)?, &mut hash)?;
        Ok(format!("{:x}", hash.finalize()) == expected)
    })()
    .unwrap_or(false)
}

fn same_plugin_lua(stock: &Path, selected: &Path) -> io::Result<bool> {
    fn roots(path: &Path) -> io::Result<Vec<std::ffi::OsString>> {
        if !fs::symlink_metadata(path)?.is_dir() {
            return Err(io::Error::other("aliased plugin Lua root"));
        }
        let mut names = Vec::new();
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            if entry.path().join("lua").is_dir() {
                if !entry.file_type()?.is_dir() {
                    return Err(io::Error::other("aliased plugin Lua directory"));
                }
                names.push(entry.file_name());
            }
        }
        names.sort_unstable();
        Ok(names)
    }
    let names = roots(stock)?;
    if names != roots(selected)? {
        return Ok(false);
    }
    for name in names {
        let path = PathBuf::from(name).join("lua");
        if !same_tree(&stock.join(&path), &selected.join(&path))? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn xdg_path(key: &str, fallback: &str) -> Option<PathBuf> {
    let root = env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|v| PathBuf::from(v).join(fallback)))?;
    Some(root.join("nefor"))
}

fn marker_matches(template: &Path) -> bool {
    let path = template.join(MARKER);
    fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() == ABI.len() as u64)
        && fs::read(path).is_ok_and(|bytes| bytes == ABI)
}

// A marker copied into a custom tree is not an opt-in. The packaged tree is
// the comparison baseline; extra files can change Lua module resolution too.
fn same_tree(stock: &Path, selected: &Path) -> io::Result<bool> {
    let source = fs::symlink_metadata(stock)?;
    let target = fs::symlink_metadata(selected)?;
    if source.is_file() && target.is_file() {
        return Ok(source.len() == target.len() && fs::read(stock)? == fs::read(selected)?);
    }
    if !source.is_dir() || !target.is_dir() {
        return Ok(false);
    }
    let names = |path: &Path| -> io::Result<Vec<_>> {
        let mut entries = fs::read_dir(path)?
            .map(|e| e.map(|e| e.file_name()))
            .collect::<io::Result<Vec<_>>>()?;
        entries.sort_unstable();
        Ok(entries)
    };
    let entries = names(stock)?;
    if entries != names(selected)? {
        return Ok(false);
    }
    for name in entries {
        if !same_tree(&stock.join(&name), &selected.join(name))? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn foreground_terminal() -> bool {
    unsafe extern "C" {
        fn getpgrp() -> c_int;
        fn tcgetpgrp(fd: c_int) -> c_int;
    }
    let (input, output, error) = (io::stdin(), io::stdout(), io::stderr());
    if !input.is_terminal() || !output.is_terminal() || !error.is_terminal() {
        return false;
    }
    let Ok(tty) = File::open("/dev/tty") else {
        return false;
    };
    // SAFETY: Linux and Darwin use int for pid_t and file descriptors.
    // All four descriptors remain open during these read-only POSIX calls.
    unsafe {
        let group = getpgrp();
        group > 0
            && [
                tty.as_raw_fd(),
                input.as_raw_fd(),
                output.as_raw_fd(),
                error.as_raw_fd(),
            ]
            .into_iter()
            .all(|fd| tcgetpgrp(fd) == group)
    }
}
