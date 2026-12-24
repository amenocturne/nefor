//
// With no `old_string`, the complete file is written from `new_string`,
// creating parents as needed. With `old_string`, one exact unique match in an
// existing UTF-8 file is replaced. An empty `new_string` is valid in both
// forms (truncate the file, or delete the matched text).
//
// Trust model matches `read_file` v1: basic-tools is trusted on the bus.
// Path-traversal / sandboxing decisions live in the gate, not here.

use serde_json::Value;
use tokio::io::AsyncWriteExt;

use crate::error::ToolError;

pub(crate) const NAME: &str = "write_file";
pub(crate) async fn run(args: &Value) -> Result<String, ToolError> {
    let parsed = parse_args(args)?;
    match parsed.old_string {
        Some(old_string) => edit_text_file(parsed.path, old_string, parsed.new_string).await,
        None => write_text_file(parsed.path, parsed.new_string).await,
    }
}

pub(super) struct ParsedArgs<'a> {
    pub(super) path: &'a str,
    pub(super) new_string: &'a str,
    pub(super) old_string: Option<&'a str>,
}

pub(super) fn parse_args(args: &Value) -> Result<ParsedArgs<'_>, ToolError> {
    let obj = args.as_object().ok_or_else(|| ToolError::BadArgs {
        tool: NAME.into(),
        message: "args must be a JSON object".into(),
    })?;
    let raw_path = obj
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::BadArgs {
            tool: NAME.into(),
            message: "missing required string field `path`".into(),
        })?;
    if raw_path.is_empty() {
        return Err(ToolError::BadArgs {
            tool: NAME.into(),
            message: "`path` must be non-empty".into(),
        });
    }
    let new_string = obj
        .get("new_string")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::BadArgs {
            tool: NAME.into(),
            message: "missing required string field `new_string`".into(),
        })?;
    let old_string = match obj.get("old_string") {
        None => None,
        Some(Value::String(value)) if value.is_empty() => {
            return Err(bad_args("`old_string` must be non-empty when present"));
        }
        Some(Value::String(value)) => Some(value.as_str()),
        Some(_) => return Err(bad_args("`old_string` must be a string when present")),
    };
    if old_string == Some(new_string) {
        return Err(bad_args("`old_string` and `new_string` must differ"));
    }
    Ok(ParsedArgs {
        path: raw_path,
        new_string,
        old_string,
    })
}

pub(crate) fn bad_args(message: &str) -> ToolError {
    ToolError::BadArgs {
        tool: NAME.into(),
        message: message.into(),
    }
}

async fn write_text_file(path: &str, content: &str) -> Result<String, ToolError> {
    // If the path already exists as a directory, refuse — overwriting a
    // directory with file bytes is never the intent and produces a
    // confusing IO error.
    if let Ok(meta) = tokio::fs::metadata(path).await {
        if meta.is_dir() {
            return Err(ToolError::IsDirectory { path: path.into() });
        }
    }

    if let Some(parent) = std::path::Path::new(path).parent() {
        if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| ToolError::Io {
                    path: path.into(),
                    message: format!("creating parent directory: {e}"),
                })?;
        }
    }

    let mut file = tokio::fs::File::create(path)
        .await
        .map_err(|e| ToolError::Io {
            path: path.into(),
            message: e.to_string(),
        })?;
    file.write_all(content.as_bytes())
        .await
        .map_err(|e| ToolError::Io {
            path: path.into(),
            message: e.to_string(),
        })?;
    file.flush().await.map_err(|e| ToolError::Io {
        path: path.into(),
        message: e.to_string(),
    })?;

    Ok(format!("wrote {} bytes to {}", content.len(), path))
}

async fn edit_text_file(
    path: &str,
    old_string: &str,
    new_string: &str,
) -> Result<String, ToolError> {
    let meta = tokio::fs::metadata(path).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ToolError::NotFound { path: path.into() }
        } else {
            ToolError::Io {
                path: path.into(),
                message: e.to_string(),
            }
        }
    })?;
    if meta.is_dir() {
        return Err(ToolError::IsDirectory { path: path.into() });
    }
    let bytes = tokio::fs::read(path).await.map_err(|e| ToolError::Io {
        path: path.into(),
        message: e.to_string(),
    })?;
    let (old_content, new_content) = replace_text(bytes, path, old_string, new_string)?;
    let mut file = tokio::fs::File::create(path)
        .await
        .map_err(|e| ToolError::Io {
            path: path.into(),
            message: e.to_string(),
        })?;
    file.write_all(new_content.as_bytes())
        .await
        .map_err(|e| ToolError::Io {
            path: path.into(),
            message: e.to_string(),
        })?;
    file.flush().await.map_err(|e| ToolError::Io {
        path: path.into(),
        message: e.to_string(),
    })?;
    Ok(format!(
        "edited {}; changed {} line(s), byte delta {}",
        path,
        changed_lines(&old_content, &new_content),
        byte_delta(old_content.len(), new_content.len())
    ))
}

pub(super) fn replace_text(
    bytes: Vec<u8>,
    path: &str,
    old_string: &str,
    new_string: &str,
) -> Result<(String, String), ToolError> {
    let (old_content, _) = locate_edit(bytes, path, old_string)?;
    let new_content = old_content.replacen(old_string, new_string, 1);
    Ok((old_content, new_content))
}

pub(super) fn locate_edit(
    bytes: Vec<u8>,
    path: &str,
    old: &str,
) -> Result<(String, usize), ToolError> {
    if bytes.iter().take(8192).any(|byte| *byte == 0) {
        return Err(ToolError::BinaryContent { path: path.into() });
    }
    let text = String::from_utf8(bytes).map_err(|_| ToolError::NotUtf8 { path: path.into() })?;
    let mut matches = text.match_indices(old);
    let (offset, _) = matches
        .next()
        .ok_or_else(|| bad_args("`old_string` was not found in the file"))?;
    if matches.next().is_some() {
        return Err(bad_args(
            "`old_string` matched multiple locations; provide more surrounding context",
        ));
    }
    Ok((text, offset))
}

pub(super) fn changed_lines(old_content: &str, new_content: &str) -> usize {
    let mut old = old_content.lines();
    let mut new = new_content.lines();
    let mut changed = 0;
    loop {
        match (old.next(), new.next()) {
            (Some(a), Some(b)) => changed += usize::from(a != b),
            (None, None) => return changed,
            (Some(_), None) => return changed + 1 + old.count(),
            (None, Some(_)) => return changed + 1 + new.count(),
        }
    }
}

pub(super) fn byte_delta(old_len: usize, new_len: usize) -> isize {
    new_len as isize - old_len as isize
}

#[cfg(test)]
mod tests;
