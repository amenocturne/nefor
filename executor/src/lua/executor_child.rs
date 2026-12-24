//! Take the private bus endpoint before running the Lua config.

use std::{
    fs::File,
    io,
    os::fd::{AsFd, AsRawFd},
    os::unix::net::UnixStream,
    path::PathBuf,
};

use super::executor::{self, ExecutorConfig};

pub async fn run_composition(
    init: PathBuf,
    argv: Vec<String>,
    config: ExecutorConfig,
) -> anyhow::Result<()> {
    let stdin = io::stdin();
    let endpoint = UnixStream::from(stdin.as_fd().try_clone_to_owned()?);
    let peer = match endpoint.peer_addr() {
        // Stopped while starting: the engine is gone, and there is nobody to run a config for.
        // macOS says EINVAL for it.
        Err(error)
            if matches!(
                error.raw_os_error(),
                Some(libc::EINVAL) | Some(libc::ENOTCONN)
            ) =>
        {
            return Ok(())
        }
        peer => peer?,
    };
    if !peer.is_unnamed() || !endpoint.local_addr()?.is_unnamed() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected an anonymous Unix socket pair",
        )
        .into());
    }
    let mut kind: libc::c_int = 0;
    let mut len = std::mem::size_of_val(&kind) as libc::socklen_t;
    // SAFETY: kind and len are live writable buffers of the indicated size.
    if unsafe {
        libc::getsockopt(
            endpoint.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            (&mut kind as *mut libc::c_int).cast(),
            &mut len,
        )
    } == -1
    {
        return Err(io::Error::last_os_error().into());
    }
    if kind != libc::SOCK_STREAM {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "expected a stream socket").into());
    }
    endpoint.set_nonblocking(true)?;
    let (reader, writer) = tokio::net::UnixStream::from_std(endpoint)?.into_split();
    let null = File::open("/dev/null")?;
    // SAFETY: both descriptors are live, and this one-shot entry runs before
    // anything else uses stdin. The protocol copy is close-on-exec.
    if unsafe { libc::dup2(null.as_raw_fd(), libc::STDIN_FILENO) } == -1 {
        return Err(io::Error::last_os_error().into());
    }
    executor::run_config(Box::pin(reader), Box::pin(writer), init, argv, config).await
}
