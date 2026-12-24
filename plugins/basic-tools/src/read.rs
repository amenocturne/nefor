//! `read_file`, and what every operation does to find its file.

use std::fs::{self, File, Metadata};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::{Map, Value};

use crate::error::{object, ToolError};

const NAME: &str = "read_file";

/// Reads the whole file if it has at most `most` bytes, or the part that the call asks for.
/// Bytes that belong to a character which doesn't fit are left for the next part.
pub(crate) fn read_file(args: &Value, most: u64) -> Result<Value, ToolError> {
    let args = object(NAME, args)?;
    let path = &path_to_read(NAME, args)?;
    let offset = whole_number(args, "offset", "a non-negative")?.unwrap_or(0);
    let max_bytes = whole_number(args, "max_bytes", "a positive")?;
    match max_bytes {
        Some(0) => {
            return Err(ToolError::bad_args(
                NAME,
                "`max_bytes` must be a positive integer",
            ))
        }
        Some(asked) if asked > most => {
            return Err(ToolError::bad_args(
                NAME,
                format!(
            "`max_bytes` must not exceed the configured maximum of {most} bytes (requested {asked})"
        ),
            ))
        }
        _ => {}
    }
    let is_part = offset > 0 || max_bytes.is_some();
    let max_bytes = max_bytes.unwrap_or(most);

    let size = regular_file(path)?.len();
    if !is_part && size > most {
        return Err(ToolError::TooLarge {
            size,
            cap: most,
            path: path.clone(),
        });
    }
    let mut file = BufReader::new(File::open(path).map_err(ToolError::at(path))?);
    if offset >= size {
        return Ok(match is_part {
            true => format!("[read_file slice: bytes {size}..{size} of {size}]\n").into(),
            false => "".into(),
        });
    }
    let start = seek_character(&mut file, offset).map_err(ToolError::at(path))?;
    if start >= size {
        return Err(ToolError::NotUtf8 { path: path.clone() });
    }

    let wanted = max_bytes.min(size - start) as usize;
    let mut bytes = Vec::with_capacity(wanted + 1);
    file.take(wanted as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(ToolError::at(path))?;
    let has_more = bytes.len() > wanted;
    bytes.truncate(wanted);
    if is_binary(&bytes) {
        return Err(ToolError::BinaryContent { path: path.clone() });
    }
    match std::str::from_utf8(&bytes) {
        Ok(_) => {}
        Err(error) if error.error_len().is_none() && has_more => {
            bytes.truncate(error.valid_up_to())
        }
        Err(_) => return Err(ToolError::NotUtf8 { path: path.clone() }),
    }
    if bytes.is_empty() {
        return Err(ToolError::bad_args(
            NAME,
            format!("no complete UTF-8 character fits max_bytes={max_bytes} at offset {start}"),
        ));
    }

    let end = start + bytes.len() as u64;
    let text = String::from_utf8_lossy(&bytes);
    if !is_part {
        return Ok(text.into());
    }
    let mut part = format!("[read_file slice: bytes {start}..{end} of {size}]\n{text}");
    if end < size {
        part += &format!("\n[... file continues; next offset: {end}; max_bytes cap: {most}]");
    }
    Ok(part.into())
}

/// Whether it is no text, judged as Git does: by a NUL near the start.
pub(crate) fn is_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8 * 1024).any(|&byte| byte == 0)
}

/// Where the first character at or after `offset` begins.
fn seek_character(file: &mut BufReader<File>, mut offset: u64) -> io::Result<u64> {
    if offset == 0 {
        return Ok(0);
    }
    file.seek(SeekFrom::Start(offset))?;
    while matches!(file.fill_buf()?, [0x80..=0xBF, ..]) {
        file.consume(1);
        offset += 1;
    }
    Ok(offset)
}

fn whole_number(
    args: &Map<String, Value>,
    field: &str,
    kind: &str,
) -> Result<Option<u64>, ToolError> {
    let wrong = |kind| ToolError::bad_args(NAME, format!("`{field}` must be {kind} integer"));
    match args.get(field) {
        None => Ok(None),
        Some(Value::Number(number)) => number.as_u64().map(Some).ok_or_else(|| wrong(kind)),
        Some(_) => Err(wrong("an")),
    }
}

/// The file a call wants to read. A relative path is taken from `cwd`, if the call has one.
pub(crate) fn path_to_read(
    tool: &'static str,
    args: &Map<String, Value>,
) -> Result<String, ToolError> {
    let path = path(tool, args)?;
    match args.get("cwd").and_then(Value::as_str) {
        Some(cwd) if !cwd.is_empty() => {
            Ok(Path::new(cwd).join(path).to_string_lossy().into_owned())
        }
        _ => Ok(path.to_owned()),
    }
}

pub(crate) fn path<'a>(
    tool: &'static str,
    args: &'a Map<String, Value>,
) -> Result<&'a str, ToolError> {
    match args.get("path").and_then(Value::as_str) {
        None => Err(ToolError::bad_args(
            tool,
            "missing required string field `path`",
        )),
        Some("") => Err(ToolError::bad_args(tool, "`path` must be non-empty")),
        Some(path) => Ok(path),
    }
}

/// About the file or device behind all links.
pub(crate) fn metadata(path: &str) -> Result<Metadata, ToolError> {
    let metadata = fs::metadata(path).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => ToolError::NotFound { path: path.into() },
        _ => ToolError::at(path)(error),
    })?;
    if metadata.is_dir() {
        return Err(ToolError::IsDirectory { path: path.into() });
    }
    Ok(metadata)
}

/// Reading anything else, such as a pipe, may never end.
pub(crate) fn regular_file(path: &str) -> Result<Metadata, ToolError> {
    let metadata = metadata(path)?;
    if !metadata.is_file() {
        return Err(ToolError::NotRegularFile { path: path.into() });
    }
    Ok(metadata)
}
