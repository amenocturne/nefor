//! Private engine launch: run one initial bus command with inherited output.
//!
//! The arguments are that command and its own arguments, run unchanged.

fn run() -> anyhow::Result<i32> {
    let command = std::env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string()
                .map_err(|_| anyhow::anyhow!("non-UTF-8 argument"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    anyhow::ensure!(!command.is_empty(), "expected an initial command");
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .try_init()
        .map_err(anyhow::Error::from_boxed)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let mut broker = nefor::bus::Broker::new();
        broker.start(command)?;
        Ok(broker.run().await?)
    })
}

fn main() -> anyhow::Result<()> {
    std::process::exit(run()?);
}
