//! Standalone private broker entry. The caller vets the staged executables and supplies its
//! canonical command vector, cwd and environment; no installation is discovered.

#[cfg(unix)]
#[path = "../src/generation/broker.rs"]
mod broker;
#[cfg(unix)]
#[path = "../src/log.rs"]
mod log;

#[cfg(unix)]
#[path = "identity.rs"]
mod identity;

#[cfg(unix)]
#[path = "../src/generation/launch.rs"]
mod launch;

#[cfg(unix)]
fn run() -> anyhow::Result<i32> {
    use anyhow::ensure;
    use std::{env, path::Path};

    let command = launch::utf8_args(launch::private_args())?;
    let [executor, role, revision, engine, inputs @ ..] = command.as_slice() else {
        anyhow::bail!("expected absolute executor, child role, revision, engine identity, config, data and --");
    };
    ensure!(role == launch::CHILD, "expected private child role");
    identity::require_revision(revision)?;
    let child = identity::executable(Path::new(executor))?;
    let identity = identity::executable(Path::new(engine))?;
    identity::not_self(&child)?;
    identity::not_self(&identity)?;
    ensure!(
        identity::distinct(&child, &identity),
        "private executor and engine identity must be distinct"
    );
    let (inputs, _argv) = launch::Inputs::parse(inputs)?;

    let report = broker::take_report_file()?;
    // SAFETY: no runtime or threads have been started.
    unsafe { launch::export_paths(inputs.config, inputs.data) };
    log::init(&log::resolve(None, inputs.data, |key| env::var(key).ok()))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let data = inputs.data.to_path_buf();
    broker::run_prepared_command(&runtime, command, report, &data)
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
