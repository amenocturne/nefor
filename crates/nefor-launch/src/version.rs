//! Build identity stamped by this crate's build script.

/// Version label, e.g. `0.1.5` or `0.1.5-12-gabcdef-dirty`.
pub const VERSION: &str = env!("NEFOR_VERSION");
/// Version label that also identifies the Git commit.
pub const FULL_VERSION: &str = env!("NEFOR_FULL_VERSION");
/// Full Git commit of this build, or empty when unknown.
pub const PRIVATE_REVISION: &str = env!("NEFOR_PRIVATE_REVISION");
