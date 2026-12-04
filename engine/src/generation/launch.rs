//! Inputs shared by the private generation roles.

use std::{env, path::Path};

pub(super) const CHILD: &str = "--private-executor-child-v1";

pub(super) fn matches_revision(revision: &str) -> bool {
    let version = env!("NEFOR_FULL_VERSION");
    matches!(revision.len(), 40 | 64)
        && revision
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && (version == revision || version.ends_with(&format!("-g{revision}")))
}

/// Must be called before starting the runtime or any threads.
pub(super) unsafe fn export_paths(config: &Path, data: &Path) {
    // SAFETY: the calling entry point runs before starting any threads.
    unsafe {
        env::set_var("NEFOR_CONFIG_DIR", config);
        env::set_var("NEFOR_DATA_DIR", data);
    }
}
