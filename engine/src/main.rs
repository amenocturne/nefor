//! Private engine launch: run one initial bus command with inherited output.
//!
//! The arguments are that command and its own arguments, run unchanged.
//! Every process the engine starts inherits its environment, including
//! `NEFOR_CONFIG_DIR` and `NEFOR_DATA_DIR`; the log goes where
//! `NEFOR_LOG_STDERR`, `NEFOR_LOG_FILE` or `NEFOR_DATA_DIR` selects.

#[cfg(unix)]
fn run() -> anyhow::Result<i32> {
    use anyhow::Context;
    use nefor_launch::{launch, log};
    use std::{env, path::PathBuf};

    let command = launch::utf8_args(launch::private_args())?;
    anyhow::ensure!(!command.is_empty(), "expected an initial command");
    let data = env::var_os("NEFOR_DATA_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .context("NEFOR_DATA_DIR must name the data directory")?;
    log::init(&log::resolve(None, &data, |key| env::var(key).ok()))?;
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
