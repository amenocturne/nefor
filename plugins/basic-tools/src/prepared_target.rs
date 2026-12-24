//! A file to write that must still be the same one when it is written.
//!
//! Between the question whether a path may be written and the writing, somebody can replace a
//! folder or a file by a link to another place. So the file and its folder are held open, which
//! keeps their numbers from being given to others, and the write goes only to them.

use std::ffi::{CString, OsStr};
use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind, Read, Seek, Write as _};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::error::ToolError;
use crate::write::{bad_args, Write};

/// The text before and after a change is held in memory.
const MOST_EDITED_BYTES: u64 = 16 * 1024 * 1024;
const MOST_WRITTEN_BYTES: usize = 32 * 1024 * 1024;

/// For opening a file only to know which one it is.
#[cfg(target_os = "macos")]
const HOLD: libc::c_int = libc::O_EVTONLY;
#[cfg(target_os = "linux")]
const HOLD: libc::c_int = libc::O_PATH;

pub(crate) struct PreparedWrite {
    /// As the call has it.
    path: String,
    is_edit: bool,
    absolute: PathBuf,
    target: Target,
}

impl PreparedWrite {
    pub(crate) fn new(args: &Value, cwd: &Path) -> Result<Self, ToolError> {
        let Write {
            path, old_string, ..
        } = Write::read(args)?;
        let absolute = absolute(path, cwd)?;
        let target = Target::find(&absolute).map_err(ToolError::at(path))?;
        if old_string.is_some() && target.file.is_none() {
            return Err(ToolError::NotFound { path: path.into() });
        }
        Ok(Self {
            path: path.into(),
            is_edit: old_string.is_some(),
            absolute,
            target,
        })
    }

    /// The path with all links followed.
    pub(crate) fn resolved(&self) -> &Path {
        &self.target.resolved
    }

    /// The texts of the call may have changed since it was prepared, but nothing else.
    pub(crate) fn execute(self, args: &Value) -> Result<String, ToolError> {
        let write = Write::read(args)?;
        if write.path != self.path {
            return Err(bad_args("approved write destination cannot be edited"));
        }
        if write.old_string.is_some() != self.is_edit {
            return Err(bad_args("approved write operation cannot be edited"));
        }
        let mut file = self.open().map_err(ToolError::at(write.path))?;
        let Some(old) = write.old_string else {
            overwrite(&mut file, write.new_string).map_err(ToolError::at(write.path))?;
            return Ok(write.wrote());
        };
        let bytes = read_edited(&mut file, write.path)?;
        let (after, edited) = write.edit(bytes, old)?;
        if after.len() > MOST_WRITTEN_BYTES {
            return Err(bad_args("prepared edit replacement exceeds the byte limit"));
        }
        overwrite(&mut file, &after).map_err(ToolError::at(write.path))?;
        Ok(edited)
    }

    fn open(&self) -> io::Result<File> {
        let now = Target::find(&self.absolute)?;
        if now != self.target {
            return Err(changed());
        }
        now.open(self.is_edit)
    }
}

fn absolute(path: &str, cwd: &Path) -> Result<PathBuf, ToolError> {
    let home = || PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let absolute = match path.strip_prefix("~/") {
        _ if path == "~" => home(),
        Some(in_home) => home().join(in_home.trim_start_matches('/')),
        None => cwd.join(path),
    };
    if !absolute.is_absolute() {
        return Err(bad_args("the supplied launch cwd or home must be absolute"));
    }
    if path.len().max(absolute.as_os_str().len()) >= libc::PATH_MAX as usize {
        return Err(bad_args(
            "prepared write path exceeds the native path limit",
        ));
    }
    Ok(absolute)
}

fn read_edited(file: &mut File, path: &str) -> Result<Vec<u8>, ToolError> {
    let size = file.metadata().map_err(ToolError::at(path))?.len();
    if size > MOST_EDITED_BYTES {
        return Err(ToolError::TooLarge {
            size,
            cap: MOST_EDITED_BYTES,
            path: path.into(),
        });
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(ToolError::at(path))?;
    Ok(bytes)
}

fn overwrite(file: &mut File, text: &str) -> io::Result<()> {
    file.rewind()?;
    file.set_len(0)?;
    file.write_all(text.as_bytes())
}

#[derive(PartialEq)]
struct Target {
    resolved: PathBuf,
    parent: Held,
    /// None if there is no such file yet.
    file: Option<Held>,
}

/// A file or folder that is held open.
struct Held {
    file: File,
    identity: Identity,
}

/// The device and the number of a file there.
type Identity = (u64, u64);

fn identity(metadata: &Metadata) -> Identity {
    (metadata.dev(), metadata.ino())
}

impl Held {
    fn new(file: File) -> io::Result<Self> {
        let identity = identity(&file.metadata()?);
        Ok(Self { file, identity })
    }
}

impl PartialEq for Held {
    fn eq(&self, other: &Self) -> bool {
        self.identity == other.identity
    }
}

impl Target {
    fn find(path: &Path) -> io::Result<Self> {
        let found = match fs::metadata(path) {
            Ok(found) => found,
            Err(error) if error.kind() == ErrorKind::NotFound => return Self::find_missing(path),
            Err(error) => return Err(error),
        };
        if !found.is_file() {
            return Err(io::Error::other("prepared writes require a regular file"));
        }
        let resolved = path.canonicalize()?;
        let parent = Held::new(open_parent(&resolved)?)?;
        let name = file_name(&resolved)?;
        if !is_regular_entry(&parent.file, name)? {
            return Err(changed());
        }
        let file = open_regular(&parent.file, name, HOLD, identity(&found))?;
        Ok(Self {
            resolved,
            parent,
            file: Some(Held::new(file)?),
        })
    }

    /// Only the file may be missing, not its folder.
    fn find_missing(path: &Path) -> io::Result<Self> {
        // `Path::parent` and `Path::file_name` ignore the end of "missing/" and "missing/.".
        let bytes = path.as_os_str().as_bytes();
        let slash = bytes.iter().rposition(|&byte| byte == b'/');
        let (parent, name) = bytes.split_at(slash.map_or(0, |slash| slash + 1));
        let name = OsStr::from_bytes(name);
        if name.is_empty() || name == "." || name == ".." {
            return Err(io::Error::other("expected a final file name"));
        }
        let found = fs::metadata(OsStr::from_bytes(parent))?;
        let resolved = Path::new(OsStr::from_bytes(parent))
            .canonicalize()?
            .join(name);
        let parent = Held::new(open_parent(&resolved)?)?;
        if !found.is_dir() || parent.identity != identity(&found) {
            return Err(changed());
        }
        // A link that leads nowhere is not a missing file.
        match is_regular_entry(&parent.file, name) {
            Err(error) if error.raw_os_error() == Some(libc::ENOENT) => Ok(Self {
                resolved,
                parent,
                file: None,
            }),
            Err(error) => Err(error),
            Ok(_) => Err(changed()),
        }
    }

    /// The file can still have been replaced since it was found, so it is checked once more,
    /// and only `overwrite` empties it.
    fn open(&self, to_read: bool) -> io::Result<File> {
        let parent = &self.parent.file;
        let name = file_name(&self.resolved)?;
        match &self.file {
            None => open_at(parent, name, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL),
            Some(file) if to_read => open_regular(parent, name, libc::O_RDWR, file.identity),
            Some(file) => open_regular(parent, name, libc::O_WRONLY, file.identity),
        }
    }
}

fn open_regular(
    folder: &File,
    name: &OsStr,
    access: libc::c_int,
    expected: Identity,
) -> io::Result<File> {
    // Opening what has become a pipe or a terminal must do nothing.
    let file = open_at(folder, name, access | libc::O_NONBLOCK | libc::O_NOCTTY)?;
    let opened = file.metadata()?;
    if !opened.is_file() || identity(&opened) != expected {
        return Err(changed());
    }
    Ok(file)
}

fn changed() -> io::Error {
    io::Error::other("prepared write target changed or is not a regular file")
}

fn file_name(path: &Path) -> io::Result<&OsStr> {
    path.file_name().ok_or_else(changed)
}

/// Goes from the root through one folder after another, and through no link.
fn open_parent(resolved: &Path) -> io::Result<File> {
    let mut components = resolved.parent().ok_or_else(changed)?.components();
    if components.next() != Some(Component::RootDir) {
        return Err(changed());
    }
    let mut folder = File::open("/")?;
    for component in components {
        let Component::Normal(name) = component else {
            return Err(changed());
        };
        folder = open_at(&folder, name, HOLD | libc::O_DIRECTORY)?;
    }
    Ok(folder)
}

/// `name` is one component. A link is an error.
fn open_at(folder: &File, name: &OsStr, flags: libc::c_int) -> io::Result<File> {
    let name = CString::new(name.as_bytes())?;
    let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let mode: libc::c_int = 0o666;
    // SAFETY: the folder is open, and the name ends with a NUL.
    let file = unsafe { libc::openat(folder.as_raw_fd(), name.as_ptr(), flags, mode) };
    if file < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the file has just been opened, and nobody else has it.
    Ok(unsafe { File::from_raw_fd(file) })
}

fn is_regular_entry(folder: &File, name: &OsStr) -> io::Result<bool> {
    let name = CString::new(name.as_bytes())?;
    let mut entry = MaybeUninit::<libc::stat>::uninit();
    // SAFETY: the folder is open, the name ends with a NUL, and there is room for the entry.
    let status = unsafe {
        libc::fstatat(
            folder.as_raw_fd(),
            name.as_ptr(),
            entry.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call has succeeded.
    let mode = unsafe { entry.assume_init() }.st_mode;
    Ok(mode & libc::S_IFMT == libc::S_IFREG)
}

#[cfg(test)]
mod tests;
