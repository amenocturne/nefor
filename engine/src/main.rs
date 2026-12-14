//! Private engine launch: run one initial bus command with inherited output.
//!
//! The arguments are that command and its own arguments, run unchanged.

#[cfg(unix)]
fn run() -> anyhow::Result<i32> {
    use nefor_launch::{launch, log};

    let command = launch::utf8_args(launch::private_args())?;
    anyhow::ensure!(!command.is_empty(), "expected an initial command");
    log::init(&log::LogDestination::Stderr)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let mut broker = nefor::bus::Broker::new();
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
