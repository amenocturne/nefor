use std::ffi::{CStr, CString, OsStr};
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Seek, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use super::write_file::{bad_args, byte_delta, changed_lines, locate_edit, parse_args};
use crate::error::ToolError;

/// Private native candidate. The caller evaluates policy against resolved_path,
/// then either drops this value or consumes it to execute the exact prepared call.
#[derive(Debug)]
pub(super) struct PreparedWrite {
    spelling: String,
    requested: PathBuf,
    target: Target,
    operation: Operation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    Replace,
    Edit,
}

// Disk input does not pass through NCP framing. Bound it by the same byte
// ceiling as one backend request, not the separate read_file result budget.
const EDIT_INPUT_CAP: usize = nefor_plugin_sdk::MAX_FRAME_BYTES;
const EDIT_OUTPUT_CAP: usize = 2 * EDIT_INPUT_CAP;

#[derive(Debug)]
pub(super) struct WriteTargetRequest {
    spelling: String,
    requested: PathBuf,
    operation: Operation,
}

#[derive(Debug)]
struct Target {
    resolved: PathBuf,
    parent: Pinned,
    leaf: Leaf,
}

#[derive(Debug)]
enum Leaf {
    Existing(Pinned),
    Missing,
}

#[derive(Debug)]
struct Pinned {
    fd: File,
    identity: Identity,
}

// Keeping the descriptors alive prevents identity reuse after unlink.
#[derive(Debug, PartialEq, Eq)]
struct Identity {
    device: u64,
    inode: u64,
}

impl Identity {
    fn of(meta: &Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
        }
    }
}

impl Pinned {
    fn new(fd: File) -> io::Result<Self> {
        let identity = Identity::of(&fd.metadata()?);
        Ok(Self { fd, identity })
    }
}

impl WriteTargetRequest {
    pub(super) fn new(args: &Value, launch_cwd: &Path, home: &Path) -> Result<Self, ToolError> {
        let args = parse_args(args)?;
        let raw = Path::new(args.path);
        let requested = if args.path == "~" {
            home.to_owned()
        } else if let Some(rest) = args.path.strip_prefix("~/") {
            home.join(rest.trim_start_matches('/'))
        } else if raw.is_absolute() {
            raw.to_owned()
        } else {
            launch_cwd.join(raw)
        };
        if !requested.is_absolute() {
            return Err(bad_args("the supplied launch cwd or home must be absolute"));
        }
        if args.path.len() >= libc::PATH_MAX as usize
            || requested.as_os_str().len() >= libc::PATH_MAX as usize
        {
            return Err(bad_args(
                "prepared write path exceeds the native path limit",
            ));
        }
        Ok(Self {
            spelling: args.path.into(),
            requested,
            operation: if args.old_string.is_some() {
                Operation::Edit
            } else {
                Operation::Replace
            },
        })
    }

    pub(super) fn resolve(self) -> Result<PreparedWrite, ToolError> {
        let Self {
            spelling,
            requested,
            operation,
        } = self;
        let target = Target::inspect(&requested).map_err(|e| io_error(Path::new(&spelling), e))?;
        if operation == Operation::Edit && matches!(target.leaf, Leaf::Missing) {
            return Err(ToolError::NotFound { path: spelling });
        }
        Ok(PreparedWrite {
            spelling,
            requested,
            target,
            operation,
        })
    }
}

impl PreparedWrite {
    pub(super) fn resolved_path(&self) -> &Path {
        &self.target.resolved
    }

    pub(super) fn execute_edited(self, args: &Value) -> Result<String, ToolError> {
        let args = parse_args(args)?;
        if args.path != self.spelling {
            return Err(bad_args("approved write destination cannot be edited"));
        }
        let operation = if args.old_string.is_some() {
            Operation::Edit
        } else {
            Operation::Replace
        };
        if self.operation != operation {
            return Err(bad_args("approved write operation cannot be edited"));
        }
        let path = args.path;
        let io = |error| io_error(Path::new(path), error);
        let mut file = self.open_for_write().map_err(io)?;
        let Some(old) = args.old_string else {
            file.set_len(0).map_err(io)?;
            file.write_all(args.new_string.as_bytes()).map_err(io)?;
            file.flush().map_err(io)?;
            return Ok(format!("wrote {} bytes to {path}", args.new_string.len()));
        };
        let size = file.metadata().map_err(io)?.len();
        if size > EDIT_INPUT_CAP as u64 {
            return Err(oversized_edit(path, size));
        }
        let bytes = read_edit_input(&mut file, path)?;
        let (before, offset) = locate_edit(bytes, path, old)?;
        let after = replacement(&before, offset, old.len(), args.new_string)?;
        file.rewind().map_err(io)?;
        file.set_len(0).map_err(io)?;
        file.write_all(after.as_bytes()).map_err(io)?;
        file.flush().map_err(io)?;
        Ok(format!(
            "edited {path}; changed {} line(s), byte delta {}",
            changed_lines(&before, &after),
            byte_delta(before.len(), after.len())
        ))
    }

    fn open_for_write(&self) -> io::Result<File> {
        // Re-resolve the original spelling to detect a retargeted alias, but
        // only open for writing under the no-follow walk of the approved path.
        let current = Target::inspect(&self.requested)?;
        if current.resolved != self.target.resolved
            || current.parent.identity != self.target.parent.identity
        {
            return Err(changed());
        }
        match (&self.target.leaf, &current.leaf) {
            (Leaf::Missing, Leaf::Missing) => {}
            (Leaf::Existing(expected), Leaf::Existing(found))
                if expected.identity == found.identity => {}
            _ => return Err(changed()),
        }
        current.open_leaf(&self.operation)
    }
}

fn oversized_edit(path: &str, size: u64) -> ToolError {
    ToolError::TooLarge {
        path: path.into(),
        size,
        cap: EDIT_INPUT_CAP as u64,
    }
}

fn read_edit_input(file: impl Read, path: &str) -> Result<Vec<u8>, ToolError> {
    let mut bytes = Vec::new();
    // Metadata is only an early rejection: the file can grow before EOF.
    file.take(EDIT_INPUT_CAP as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| io_error(Path::new(path), error))?;
    if bytes.len() > EDIT_INPUT_CAP {
        return Err(oversized_edit(path, bytes.len() as u64));
    }
    Ok(bytes)
}

fn replacement(
    before: &str,
    offset: usize,
    old_len: usize,
    new: &str,
) -> Result<String, ToolError> {
    let len = (before.len() - old_len)
        .checked_add(new.len())
        .filter(|&len| len <= EDIT_OUTPUT_CAP)
        .ok_or_else(|| bad_args("prepared edit replacement exceeds the byte limit"))?;
    let mut after = String::with_capacity(len);
    after.push_str(&before[..offset]);
    after.push_str(new);
    after.push_str(&before[offset + old_len..]);
    Ok(after)
}

impl Target {
    fn open_leaf(&self, operation: &Operation) -> io::Result<File> {
        let name = c_name(leaf_of(&self.resolved)?)?;
        let dir = &self.parent.fd;
        match &self.leaf {
            Leaf::Missing => open_at(dir, &name, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL),
            Leaf::Existing(expected) => {
                let access = match operation {
                    Operation::Replace => libc::O_WRONLY,
                    Operation::Edit => libc::O_RDWR,
                };
                // No O_TRUNC: there is still a gap between inspection and open.
                let fd = open_at(dir, &name, access | libc::O_NONBLOCK | libc::O_NOCTTY)?;
                let meta = fd.metadata()?;
                if !meta.is_file() || Identity::of(&meta) != expected.identity {
                    return Err(changed());
                }
                Ok(fd)
            }
        }
    }

    fn inspect(requested: &Path) -> io::Result<Self> {
        match fs::metadata(requested) {
            Ok(meta) if meta.is_file() => {
                let resolved = requested.canonicalize()?;
                let parent = walk_parent(&resolved)?;
                let name = c_name(leaf_of(&resolved)?)?;
                if !leaf_stat(&parent.fd, &name)?.is_regular() {
                    return Err(changed());
                }
                let fd = open_at(
                    &parent.fd,
                    &name,
                    PIN_LEAF | libc::O_NONBLOCK | libc::O_NOCTTY,
                )?;
                let pinned_meta = fd.metadata()?;
                let identity = Identity::of(&pinned_meta);
                if !pinned_meta.is_file() || identity != Identity::of(&meta) {
                    return Err(changed());
                }
                Ok(Self {
                    resolved,
                    parent,
                    leaf: Leaf::Existing(Pinned { fd, identity }),
                })
            }
            Ok(_) => Err(io::Error::other("prepared writes require a regular file")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Self::inspect_missing(requested),
            Err(e) => Err(e),
        }
    }

    fn inspect_missing(requested: &Path) -> io::Result<Self> {
        // Path::parent normalizes terminal dots/slashes. Split the raw spelling
        // so missing/ and missing/. cannot be treated as a creatable file.
        let bytes = requested.as_os_str().as_bytes();
        let Some(separator) = bytes.iter().rposition(|byte| *byte == b'/') else {
            return Err(io::Error::other("expected an absolute target"));
        };
        let (raw_parent, tail) = bytes.split_at(separator);
        let leaf = &tail[1..];
        if leaf.is_empty() || leaf == b"." || leaf == b".." {
            return Err(io::Error::other("expected a final file name"));
        }
        let leaf = OsStr::from_bytes(leaf);
        let raw_parent = Path::new(OsStr::from_bytes(if raw_parent.is_empty() {
            b"/"
        } else {
            raw_parent
        }));
        let meta = fs::metadata(raw_parent)?;
        let resolved = raw_parent.canonicalize()?.join(leaf);
        let parent = walk_parent(&resolved)?;
        if !meta.is_dir() || parent.identity != Identity::of(&meta) {
            return Err(changed());
        }
        match leaf_stat(&parent.fd, &c_name(leaf)?) {
            // No-follow stat: a dangling link is an entry, not a missing file.
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => Ok(Self {
                resolved,
                parent,
                leaf: Leaf::Missing,
            }),
            Err(e) => Err(e),
            Ok(_) => Err(changed()),
        }
    }
}

#[cfg(target_os = "macos")]
const PIN_LEAF: libc::c_int = libc::O_EVTONLY;
#[cfg(target_os = "linux")]
const PIN_LEAF: libc::c_int = libc::O_PATH;

fn walk_parent(resolved: &Path) -> io::Result<Pinned> {
    let mut parts = resolved.parent().ok_or_else(changed)?.components();
    if parts.next() != Some(Component::RootDir) {
        return Err(changed());
    }
    let mut dir = File::open("/")?;
    for component in parts {
        let Component::Normal(name) = component else {
            return Err(changed());
        };
        dir = open_at(&dir, &c_name(name)?, PIN_LEAF | libc::O_DIRECTORY)?;
    }
    Pinned::new(dir)
}

fn open_at(dir: &File, name: &CStr, flags: libc::c_int) -> io::Result<File> {
    // SAFETY: dir is live and name is NUL-terminated. All names are single components.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o666 as libc::c_int,
        )
    };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        // SAFETY: openat returned a new descriptor owned by this call.
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

struct LeafStat(libc::stat);

impl LeafStat {
    fn is_regular(&self) -> bool {
        self.0.st_mode & libc::S_IFMT == libc::S_IFREG
    }
}

fn leaf_stat(dir: &File, name: &CStr) -> io::Result<LeafStat> {
    let mut stat = MaybeUninit::uninit();
    // SAFETY: dir/name are valid and stat is writable; success initializes stat.
    if unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(LeafStat(unsafe { stat.assume_init() }))
}

fn leaf_of(path: &Path) -> io::Result<&OsStr> {
    path.file_name().ok_or_else(changed)
}

fn c_name(name: &OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes()).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
}

fn changed() -> io::Error {
    io::Error::other("prepared write target changed or is not a regular file")
}

fn io_error(path: &Path, error: io::Error) -> ToolError {
    ToolError::Io {
        path: path.display().to_string(),
        message: error.to_string(),
    }
}
