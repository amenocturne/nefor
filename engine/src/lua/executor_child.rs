//! Take the private protocol endpoint before running an owned Lua config.

use std::{
    fs::File,
    io,
    os::fd::{AsFd, AsRawFd},
    os::unix::net::UnixStream,
    path::PathBuf,
};

use super::executor::{self, ExecutorConfig, LuaExecutorEnd};

#[derive(Debug, thiserror::Error)]
pub enum ChildError {
    #[error("taking owned executor protocol: {0}")]
    Protocol(#[from] io::Error),
    #[error("running executor config: {0}")]
    Lua(#[from] mlua::Error),
}

/// One-shot child entry, called before reading stdin or launching any native
/// process. The caller must exit the child after observing this result. EOF
/// here is a transport observation, not proof the broker selected shutdown.
pub async fn run(
    init: PathBuf,
    argv: Vec<String>,
    config: ExecutorConfig,
) -> Result<LuaExecutorEnd, ChildError> {
    run_with_lua(init, argv, config, mlua::Lua::new, false).await
}

/// Standalone composition entry with the same standard libraries as the public host.
#[cfg(feature = "private-executor")]
pub async fn run_composition(
    init: PathBuf,
    argv: Vec<String>,
    config: ExecutorConfig,
) -> Result<LuaExecutorEnd, ChildError> {
    run_with_lua(init, argv, config, super::vm::new_composition_lua, true).await
}

async fn run_with_lua(
    init: PathBuf,
    argv: Vec<String>,
    config: ExecutorConfig,
    new_lua: fn() -> mlua::Lua,
    private_sessions_role: bool,
) -> Result<LuaExecutorEnd, ChildError> {
    let stdin = io::stdin();
    let endpoint = UnixStream::from(stdin.as_fd().try_clone_to_owned()?);
    if !endpoint.peer_addr()?.is_unnamed() || !endpoint.local_addr()?.is_unnamed() {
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
    Ok(executor::run_config_with_lua(
        Box::pin(reader),
        Box::pin(writer),
        init,
        argv,
        config,
        new_lua,
        private_sessions_role,
    )
    .await?)
}
