mod channel;
mod installed;
mod recovery;
mod supervisor;

pub use installed::launch_installed;
pub use supervisor::launch_staging;

use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Handoff {
    next_session: Session,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Session {
    resume: Option<String>,
    permission_mode: String,
    request_id: Option<String>,
}
