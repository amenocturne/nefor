//! Byte-transparent bridge. stdin EOF half-closes the socket; the remote can
//! still reply. Remote EOF ends the process even when stdin remains open.
use std::{env, io, net::Shutdown, os::unix::net::UnixStream, thread};

fn main() -> anyhow::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    anyhow::ensure!(args.len() == 1, "expected a Unix socket path");
    let mut reader = UnixStream::connect(&args[0])?;
    let mut writer = reader.try_clone()?;
    thread::spawn(move || {
        if let Err(error) = io::copy(&mut io::stdin().lock(), &mut writer)
            .and_then(|_| writer.shutdown(Shutdown::Write))
        {
            eprintln!("connector stdin: {error}");
            std::process::exit(1);
        }
    });
    io::copy(&mut reader, &mut io::stdout().lock())?;
    Ok(())
}
