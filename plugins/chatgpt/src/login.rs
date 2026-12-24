//! A login, and the file that keeps it.

use std::fs::OpenOptions;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(crate) const FILE: &str = "chatgpt-auth.json";

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Login {
    pub(crate) tokens: Tokens,
    last_refresh: DateTime<Utc>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Tokens {
    pub(crate) id_token: String,
    pub(crate) access_token: String,
    pub(crate) refresh_token: String,
    /// The workspace, which the service wants to know with each request. Some accounts have
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) account_id: Option<String>,
}

/// The folder of everything this program keeps: `$NEFOR_DATA_DIR`, or else `nefor` in the
/// data folder of the system.
pub(crate) fn folder() -> io::Result<PathBuf> {
    if let Ok(folder) = std::env::var("NEFOR_DATA_DIR") {
        return Ok(folder.into());
    }
    let system = dirs::data_dir().ok_or_else(|| {
        io::Error::other("this system has no data folder; set NEFOR_DATA_DIR to one")
    })?;
    Ok(system.join("nefor"))
}

impl Login {
    pub(crate) fn new(tokens: Tokens) -> Self {
        Self {
            tokens,
            last_refresh: Utc::now(),
        }
    }

    /// Given with `token.set`: nothing can renew it, and it is not in the file.
    pub(crate) fn is_given(&self) -> bool {
        self.tokens.refresh_token.is_empty()
    }

    /// Whether it is time to renew it: five minutes before the end. Codex renews a token
    /// that doesn't say its end after eight days.
    pub(crate) fn ends_soon(&self) -> bool {
        let end = claims(&self.tokens.access_token).and_then(|claims| claims["exp"].as_i64());
        match end {
            Some(end) => Utc::now().timestamp() >= end.saturating_sub(5 * 60),
            None => Utc::now() - self.last_refresh >= TimeDelta::days(8),
        }
    }

    pub(crate) fn load(file: &Path) -> Result<Option<Self>, String> {
        let failed = |error: String| format!("{}: {error}", file.display());
        match std::fs::read(file) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| failed(error.to_string())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(failed(error.to_string())),
        }
    }

    /// Replaces the file as a whole, so that nobody reads half of it and a crash leaves the
    /// old one. If it is a link, what it links to is replaced.
    pub(crate) fn save(&self, file: &Path) -> io::Result<()> {
        let file = &match std::fs::symlink_metadata(file) {
            Ok(link) if link.is_symlink() => file.canonicalize()?,
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
            _ => file.to_owned(),
        };
        let folder = file.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(folder)?;
        let new = folder.join(format!(".{FILE}.{}.tmp", uuid::Uuid::new_v4()));
        let saved = self
            .write(&new)
            .and_then(|()| std::fs::rename(&new, file))
            .and_then(|()| OpenOptions::new().read(true).open(folder)?.sync_all());
        if saved.is_err() {
            let _ = std::fs::remove_file(new);
        }
        saved
    }

    fn write(&self, new: &Path) -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(new)?;
        file.write_all(&serde_json::to_vec_pretty(self)?)?;
        file.sync_all()
    }
}

/// What a JWT says, if it is one.
fn claims(jwt: &str) -> Option<Value> {
    let payload = jwt.split('.').nth(1)?;
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()
}

pub(crate) fn account_id(id_token: &str) -> Option<String> {
    let claims = claims(id_token)?;
    let account = claims["https://api.openai.com/auth"]["chatgpt_account_id"].as_str();
    account.map(str::to_owned)
}
