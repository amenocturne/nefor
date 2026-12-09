//! Private engine launch: run one initial bus command with inherited output.

#[cfg(unix)]
use nefor_launch::{identity, launch, log};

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
    ensure!(
        identity::distinct(&child, &identity),
        "private executor and engine identity must be distinct"
    );
    let (inputs, _argv) = launch::Inputs::parse(inputs)?;

    // SAFETY: no runtime or threads have been started.
    unsafe { launch::export_paths(inputs.config, inputs.data) };
    let log_destination = log::resolve(None, inputs.data, |key| env::var(key).ok());
    log::init(&log_destination)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let mut broker = nefor::ncp::Broker::new();
        broker.start(command)?;
        Ok(broker.run().await)
    })
}

#[cfg(unix)]
fn main() -> anyhow::Result<()> {
    std::process::exit(run()?);
}

#[cfg(not(unix))]
fn main() {
    eprintln!("the engine requires Unix");
    std::process::exit(1);
}
