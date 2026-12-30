//! `nefor-engine nefor-lua-executor <config folder> <data folder> [arguments]`:
//! run the `init.lua` of that folder. It finds the arguments in
//! `nefor.runtime.argv`.

use std::{
    error::Error,
    fs::File,
    io::{self, Write},
    os::fd::AsFd,
    path::Path,
};

use nefor_lua_executor::{paths::DataDir, ConfigError, RunError};
use tokio::net::UnixStream;

/// The exit status for a mistake in the config, also when it finds it itself.
const CONFIG_MISTAKE: i32 = 2;

#[derive(Debug, thiserror::Error)]
enum ExecutorError {
    #[error("non-UTF-8 argument")]
    NonUtf8Argument,
    #[error("expected a config folder and a data folder")]
    MissingDirectories,
    #[error("expected absolute config and data directories")]
    RelativeDirectory,
    #[error(transparent)]
    Tracing(#[from] Box<dyn Error + Send + Sync>),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("nefor-engine starts this program, with a socket as its standard input")]
    EngineSocket(#[source] io::Error),
    #[error(transparent)]
    Run(#[from] RunError),
}

fn main() {
    let code = match run() {
        Ok(()) => 0,
        Err(ExecutorError::Run(RunError::Config(
            error @ (ConfigError::Unreadable(_) | ConfigError::Raised(_)),
        ))) => {
            let _ = writeln!(io::stderr(), "nefor: {error}");
            CONFIG_MISTAKE
        }
        Err(error) => {
            let _ = writeln!(io::stderr(), "Error: {error}");
            if let Some(source) = error.source() {
                let _ = writeln!(io::stderr(), "\nCaused by:\n    {source}");
            }
            1
        }
    };
    std::process::exit(code);
}

fn run() -> Result<(), ExecutorError> {
    let args = std::env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string()
                .map_err(|_| ExecutorError::NonUtf8Argument)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let [config, data, argv @ ..] = args.as_slice() else {
        return Err(ExecutorError::MissingDirectories);
    };
    let (config, data) = (Path::new(config), Path::new(data));
    if !config.is_absolute() || !data.is_absolute() {
        return Err(ExecutorError::RelativeDirectory);
    }
    // SAFETY: no runtime or threads have been started.
    unsafe {
        std::env::set_var("NEFOR_CONFIG_DIR", config);
        std::env::set_var("NEFOR_DATA_DIR", data);
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_ansi(false)
        .with_writer(io::stderr)
        // Reporting a failed stderr write back to stderr can panic.
        .log_internal_errors(false)
        .try_init()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let Some(socket) = take_socket().map_err(ExecutorError::EngineSocket)? else {
        return Ok(());
    };
    runtime.block_on(async {
        nefor_lua_executor::run(
            UnixStream::from_std(socket)?,
            config.join("init.lua"),
            argv.to_vec(),
            DataDir::new(data.to_path_buf()),
        )
        .await?;
        Ok(())
    })
}

/// The socket of the engine. Whoever reads stdin after this finds it empty, so
/// a program the config starts can't take the engine's messages.
fn take_socket() -> io::Result<Option<std::os::unix::net::UnixStream>> {
    let stdin = io::stdin();
    let socket = std::os::unix::net::UnixStream::from(stdin.as_fd().try_clone_to_owned()?);
    match socket.peer_addr() {
        // Stopped while starting: the engine is gone, and there is nobody to
        // run a config for. macOS says EINVAL for it.
        Err(error) if matches!(error.raw_os_error(), Some(libc::EINVAL | libc::ENOTCONN)) => {
            return Ok(None)
        }
        peer => peer?,
    };
    socket.set_nonblocking(true)?;
    let null = File::open("/dev/null")?;
    rustix::stdio::dup2_stdin(null)?;
    Ok(Some(socket))
}
