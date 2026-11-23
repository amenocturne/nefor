//! On-disk token persistence and JWT claim extraction.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use base64::Engine;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::ChatgptError;

/// Bearer access token for the Responses API.
///
/// Wrapped so callers can't accidentally swap an access token, refresh
/// token, or id_token around — all three are JWTs and look identical at
/// the type level otherwise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AccessToken(pub String);

impl std::fmt::Display for AccessToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Long-lived token used to mint new access tokens via
/// `/oauth/token` (grant_type=refresh_token).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RefreshToken(pub String);

impl std::fmt::Display for RefreshToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// OpenAI workspace/account identifier extracted from the id_token's
/// `https://api.openai.com/auth.chatgpt_account_id` claim. Required by
/// the Responses API on the `chatgpt-account-id` header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ChatgptAccountId(pub String);

impl std::fmt::Display for ChatgptAccountId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// What we persist on disk after a successful login or refresh.
///
/// `id_token` is kept raw so future code can re-extract claims (e.g.
/// plan type, fedramp flag) without storing every possible field in
/// this struct.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenData {
    pub id_token: String,
    pub access_token: AccessToken,
    pub refresh_token: RefreshToken,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<ChatgptAccountId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthDotJson {
    pub tokens: TokenData,
    pub last_refresh: DateTime<Utc>,
}

/// Subset of id_token claims relevant to this plugin. Codex's
/// `IdTokenInfo` has more fields (plan type, fedramp, email) — we
/// extract only what Phase 2 needs and leave room to grow.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IdTokenInfo {
    pub chatgpt_account_id: Option<ChatgptAccountId>,
}

/// Resolve the on-disk path for the auth file.
///
/// Priority: `$NEFOR_DATA_DIR/chatgpt-auth.json` →
/// `dirs::data_dir()/nefor/chatgpt-auth.json`.
pub fn default_auth_path() -> Result<PathBuf, ChatgptError> {
    if let Ok(dir) = std::env::var("NEFOR_DATA_DIR") {
        return Ok(PathBuf::from(dir).join("chatgpt-auth.json"));
    }
    let base = dirs::data_dir().ok_or(ChatgptError::DataDirUnavailable)?;
    Ok(base.join("nefor").join("chatgpt-auth.json"))
}

/// Read and deserialize the auth file. `None` if the file does not
/// exist — first-run state, not an error.
pub fn load(path: &Path) -> Result<Option<AuthDotJson>, ChatgptError> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let parsed: AuthDotJson = serde_json::from_slice(&bytes)?;
            Ok(Some(parsed))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

/// Atomically replace the auth file with a fully flushed same-directory
/// temporary file. If the configured path is a symlink, replace its existing
/// target instead. On Unix the mode is `0600`.
pub fn save(path: &Path, auth: &AuthDotJson) -> Result<(), ChatgptError> {
    let target;
    let path = match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_symlink() => {
            target = path.canonicalize()?;
            target.as_path()
        }
        Ok(_) => path,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => path,
        Err(err) => return Err(err.into()),
    };
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("chatgpt-auth.json");
    let temp_path = parent.join(format!(".{file_name}.{}.tmp", uuid::Uuid::new_v4()));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let result = (|| -> Result<(), ChatgptError> {
        let mut file = opts.open(&temp_path)?;
        let bytes = serde_json::to_vec_pretty(auth)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        replace_file(&temp_path, path)?;
        #[cfg(unix)]
        OpenOptions::new().read(true).open(parent)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    result
}

#[cfg(not(windows))]
fn replace_file(temp_path: &Path, path: &Path) -> std::io::Result<()> {
    std::fs::rename(temp_path, path)
}

#[cfg(windows)]
fn replace_file(temp_path: &Path, path: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let source: Vec<u16> = temp_path.as_os_str().encode_wide().chain(Some(0)).collect();
    let destination: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let result = unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if result == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Pull the middle JWT segment and base64url-decode it to JSON. JWTs
/// produced by auth.openai.com are unpadded, so URL_SAFE_NO_PAD is the
/// right engine here.
pub fn decode_jwt_payload(jwt: &str) -> Result<serde_json::Value, ChatgptError> {
    let mut parts = jwt.split('.');
    let (Some(_h), Some(payload), Some(_s)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(ChatgptError::MalformedJwt(
            "expected three dot-separated segments",
        ));
    };
    if payload.is_empty() {
        return Err(ChatgptError::MalformedJwt("empty payload segment"));
    }
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload)?;
    let value: serde_json::Value = serde_json::from_slice(&bytes)?;
    Ok(value)
}

/// Walk the OpenAI auth claim namespace and pull
/// `chatgpt_account_id`. Returns an `IdTokenInfo` even when the claim
/// is absent — that's a legitimate state (free-tier accounts may not
/// have one) and we don't want to fail the whole login on it.
pub fn parse_chatgpt_jwt_claims(jwt: &str) -> Result<IdTokenInfo, ChatgptError> {
    let value = decode_jwt_payload(jwt)?;
    let account_id = value
        .get("https://api.openai.com/auth")
        .and_then(|v| v.get("chatgpt_account_id"))
        .and_then(|v| v.as_str())
        .map(|s| ChatgptAccountId(s.to_string()));
    Ok(IdTokenInfo {
        chatgpt_account_id: account_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth_record(version: &str) -> AuthDotJson {
        AuthDotJson {
            tokens: TokenData {
                id_token: format!("id-{version}"),
                access_token: AccessToken(format!("access-{version}")),
                refresh_token: RefreshToken(format!("refresh-{version}")),
                account_id: Some(ChatgptAccountId("synthetic-account".into())),
            },
            last_refresh: Utc::now(),
        }
    }

    #[test]
    fn save_creates_and_replaces_direct_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new-parent/auth.json");
        let original = auth_record("original");
        let updated = auth_record("updated");
        save(&path, &original).unwrap();
        assert_eq!(load(&path).unwrap().as_ref(), Some(&original));
        save(&path, &updated).unwrap();
        assert_eq!(load(&path).unwrap(), Some(updated));
    }

    #[cfg(unix)]
    #[test]
    fn save_atomically_replaces_relative_symlink_target() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("shared/auth.json");
        let link = dir.path().join("local/auth.json");
        let relative_target = Path::new("../shared/auth.json");
        let original = auth_record("original");
        let updated = auth_record("updated");
        save(&target, &original).unwrap();
        std::fs::create_dir(dir.path().join("local")).unwrap();
        symlink(relative_target, &link).unwrap();
        let old_file = std::fs::File::open(&target).unwrap();

        save(&link, &updated).unwrap();

        assert_eq!(std::fs::read_link(&link).unwrap(), relative_target);
        assert_eq!(load(&link).unwrap().as_ref(), Some(&updated));
        assert_eq!(load(&target).unwrap(), Some(updated));
        assert_eq!(
            serde_json::from_reader::<_, AuthDotJson>(old_file).unwrap(),
            original
        );
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[cfg(unix)]
    #[test]
    fn save_does_not_replace_dangling_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("auth.json");
        let missing = Path::new("missing.json");
        std::os::unix::fs::symlink(missing, &link).unwrap();

        assert!(save(&link, &auth_record("new")).is_err());
        assert_eq!(std::fs::read_link(&link).unwrap(), missing);
        assert!(!dir.path().join(missing).exists());
    }
}
