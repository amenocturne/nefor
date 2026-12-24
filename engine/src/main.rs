//! `nefor-engine <command> [arguments]`: run the command as the engine's client.

fn main() -> anyhow::Result<()> {
    let command = std::env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string()
                .map_err(|_| anyhow::anyhow!("non-UTF-8 argument"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .try_init()
        .map_err(anyhow::Error::from_boxed)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let code = runtime.block_on(nefor::run(&command))?;
    // Closes every pipe; the programs that still run see the end of their input.
    drop(runtime);
    std::process::exit(code);
}
