use std::{
    env,
    fs::Metadata,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
};

use anyhow::{ensure, Context, Result};

pub(crate) fn require_revision(revision: &str) -> Result<()> {
    ensure!(
        matches!(revision.len(), 40 | 64)
            && revision
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && revision == env!("NEFOR_PRIVATE_REVISION"),
        "private launch revision does not match this build"
    );
    Ok(())
}

pub(crate) fn executable(path: &Path) -> Result<Metadata> {
    ensure!(
        path.is_absolute(),
        "private executable must have an absolute canonical path"
    );
    ensure!(
        path.canonicalize()?.as_os_str() == path.as_os_str(),
        "private executable must have an absolute canonical path"
    );
    let metadata = path
        .metadata()
        .with_context(|| format!("reading {}", path.display()))?;
    ensure!(
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0,
        "private executable is not an executable file: {}",
        path.display()
    );
    Ok(metadata)
}

pub(crate) fn distinct(left: &Metadata, right: &Metadata) -> bool {
    (left.dev(), left.ino()) != (right.dev(), right.ino())
}

pub(crate) fn not_self(metadata: &Metadata) -> Result<()> {
    ensure!(
        distinct(metadata, &env::current_exe()?.metadata()?),
        "private executable must not be the current process executable"
    );
    Ok(())
}
