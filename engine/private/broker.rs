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

// The prepared package contract belongs to this entry alone, not to the embedded generation.
#[cfg(unix)]
fn run_prepared_command(
    runtime: &tokio::runtime::Runtime,
    command: Vec<String>,
    output: std::fs::File,
    data: &std::path::Path,
) -> anyhow::Result<i32> {
    use anyhow::{ensure, Context};
    let packages = data.join("packages");
    let lock = packages.join("prepared.lock");
    match lock.symlink_metadata() {
        // Generic standalone staging callers have no prepared package contract.
        // The stock private configuration independently requires and verifies it.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return broker::run_command(runtime, command, output);
        }
        Err(err) => return Err(err).context("reading prepared package lock metadata"),
        Ok(meta) => ensure!(meta.is_file(), "expected a regular prepared package lock"),
    }
    let path = packages.join("da/tag-v0%2e3%2e0/bin/da");
    let classifier = nefor::ncp::private_broker::VerifiedDa::from_package(&path)
        .with_context(|| format!("verifying prepared classifier {}", path.display()))?;
    broker::shared_report(
        runtime.block_on(nefor::ncp::private_broker::run_with_classifier(
            std::sync::Arc::new(std::sync::Mutex::new(nefor::ncp::BrokerShared::new())),
            nefor_protocol::PluginName::new("config-lua")?,
            command,
            std::time::Duration::from_secs(30),
            classifier,
        )),
        output,
    )
}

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
    run_prepared_command(&runtime, command, report, &data)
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
