//! `write_file`: a whole file, or an exact change in one.

use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::error::{object, ToolError};
use crate::read;

const NAME: &str = "write_file";

pub(crate) fn bad_args(message: &str) -> ToolError {
    ToolError::bad_args(NAME, message)
}

pub(crate) struct Write<'a> {
    pub(crate) path: &'a str,
    /// What to replace. Without it, `new_string` is the whole file.
    pub(crate) old_string: Option<&'a str>,
    pub(crate) new_string: &'a str,
}

impl<'a> Write<'a> {
    pub(crate) fn read(args: &'a Value) -> Result<Self, ToolError> {
        let args = object(NAME, args)?;
        let path = read::path(NAME, args)?;
        let new_string = args
            .get("new_string")
            .and_then(Value::as_str)
            .ok_or_else(|| bad_args("missing required string field `new_string`"))?;
        let old_string = match args.get("old_string") {
            None => None,
            Some(Value::String(old)) if old.is_empty() => {
                return Err(bad_args("`old_string` must be non-empty when present"));
            }
            Some(Value::String(old)) => Some(old.as_str()),
            Some(_) => return Err(bad_args("`old_string` must be a string when present")),
        };
        if old_string == Some(new_string) {
            return Err(bad_args("`old_string` and `new_string` must differ"));
        }
        Ok(Self {
            path,
            old_string,
            new_string,
        })
    }

    pub(crate) fn wrote(&self) -> String {
        format!("wrote {} bytes to {}", self.new_string.len(), self.path)
    }

    /// The new text of a file with these `bytes`, and what the caller is told once it is
    /// written.
    pub(crate) fn edit(&self, bytes: Vec<u8>, old: &str) -> Result<(String, String), ToolError> {
        let path = self.path;
        if read::is_binary(&bytes) {
            return Err(ToolError::BinaryContent { path: path.into() });
        }
        let before =
            String::from_utf8(bytes).map_err(|_| ToolError::NotUtf8 { path: path.into() })?;
        match before.match_indices(old).take(2).count() {
            0 => return Err(bad_args("`old_string` was not found in the file")),
            1 => {}
            _ => {
                return Err(bad_args(
                    "`old_string` matched multiple locations; provide more surrounding context",
                ))
            }
        }
        let after = before.replacen(old, self.new_string, 1);
        let edited = format!(
            "edited {path}; changed {} line(s), byte delta {}",
            changed_lines(&before, &after),
            after.len() as i64 - before.len() as i64,
        );
        Ok((after, edited))
    }
}

/// Lines are compared by their number: after a line that was added, all count as changed.
fn changed_lines(before: &str, after: &str) -> usize {
    let (before_count, after_count) = (before.lines().count(), after.lines().count());
    let differing = before.lines().zip(after.lines()).filter(|(a, b)| a != b);
    differing.count() + before_count.abs_diff(after_count)
}

/// The text before and after a change is held in memory.
pub(crate) fn check_edited(size: u64, most: u64, path: &str) -> Result<(), ToolError> {
    if size > most {
        return Err(ToolError::TooLarge {
            size,
            cap: most,
            path: path.into(),
        });
    }
    Ok(())
}

/// A file that has more than `most_edited` bytes is not changed in part.
pub(crate) fn write_file(args: &Value, most_edited: u64) -> Result<Value, ToolError> {
    let write = Write::read(args)?;
    let path = write.path;
    let Some(old) = write.old_string else {
        if fs::metadata(path).is_ok_and(|metadata| metadata.is_dir()) {
            return Err(ToolError::IsDirectory { path: path.into() });
        }
        create_parent(path)?;
        fs::write(path, write.new_string).map_err(ToolError::at(path))?;
        return Ok(write.wrote().into());
    };
    check_edited(read::metadata(path)?.len(), most_edited, path)?;
    let bytes = fs::read(path).map_err(ToolError::at(path))?;
    let (after, edited) = write.edit(bytes, old)?;
    fs::write(path, after).map_err(ToolError::at(path))?;
    Ok(edited.into())
}

fn create_parent(path: &str) -> Result<(), ToolError> {
    let parent = Path::new(path).parent();
    let Some(parent) = parent.filter(|parent| !parent.as_os_str().is_empty()) else {
        return Ok(());
    };
    fs::create_dir_all(parent).map_err(|error| ToolError::Io {
        path: path.into(),
        message: format!("creating parent directory: {error}"),
    })
}
