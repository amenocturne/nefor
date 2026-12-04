//! Private proof driver. The caller vets the staged engine and supplies its
//! canonical command vector, cwd and environment; no installation is discovered.

#[cfg(unix)]
#[path = "../src/generation/broker.rs"]
mod broker;
#[cfg(unix)]
#[path = "../src/log.rs"]
mod log;

#[cfg(unix)]
#[path = "../src/generation/launch.rs"]
mod launch;

#[cfg(unix)]
fn run() -> anyhow::Result<i32> {
    use anyhow::{ensure, Context};
    use std::{env, os::unix::fs::PermissionsExt, path::Path};

    let command = env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().ok().context("non-UTF-8 private argv"))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let [engine, role, revision, config, data, separator, ..] = command.as_slice() else {
        anyhow::bail!("expected absolute engine, child role, revision, config, data and --");
    };
    ensure!(
        role == launch::CHILD && separator == "--",
        "expected private child role and argv separator"
    );
    ensure!(
        launch::matches_revision(revision),
        "private launch revision does not match this broker"
    );
    let engine = Path::new(engine);
    ensure!(
        engine.is_absolute() && engine.canonicalize()?.as_os_str() == engine.as_os_str(),
        "private child engine must be an absolute canonical executable"
    );
    let metadata = engine.metadata()?;
    ensure!(
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0,
        "private child engine is not an executable file"
    );
    ensure!(
        engine != env::current_exe()?.canonicalize()?,
        "private child cannot be this broker"
    );
    ensure!(
        Path::new(config).is_absolute() && Path::new(data).is_absolute(),
        "private launch requires absolute config and data directories"
    );

    let report = broker::take_report_file()?;
    // SAFETY: no runtime or threads have been started.
    unsafe { launch::export_paths(Path::new(config), Path::new(data)) };
    log::init(&log::resolve(None, Path::new(data), |key| {
        env::var(key).ok()
    }))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    broker::run_command(&runtime, command, report)
}

#[cfg(unix)]
fn main() -> anyhow::Result<()> {
    std::process::exit(run()?);
}

#[cfg(not(unix))]
fn main() {
    eprintln!("the private broker requires Unix");
    std::process::exit(1);
}
