//! `nefor.fs` — synchronous filesystem primitives for Lua.
//!
//! `nefor.fs.read(path)` returns the file's raw bytes as a Lua string and
//! a nil error, or nil and an I/O error string. Invalid argument types raise.
//! Filesystem mutations return status tables (`{ ok = false, error = "..." }`).
//! Boolean-shaped queries (`exists`, `is_dir`, `is_symlink`) return
//! plain `bool` to keep the call-sites readable.
//!
//! `nefor.fs.temp_dir(parent) -> path | nil, err` atomically creates a
//! unique directory in an existing parent. The caller must move or remove it.
//!
//! `nefor.fs.open_verified_append(path, chunks)` returns an append-only handle
//! (`write`, `flush`, `close`) or nil and an error. It checks the complete byte
//! sequence through the same file descriptor, without creating or changing it.
//! It does not lock the file against external edits.
//!
//! `open_append_scan(path)` returns a read-only scan and sampled length.
//! `scan:read_line()` yields exact bytes (including a delimiter if present).
//! After reading the prefix, `scan:verify_append()` returns false while
//! checking, true and a writer on success, or nil, nil, error. `scan:close()`
//! releases both descriptors, except a writer already returned to the caller.
//!
//! `nefor.fs.list_dir(path) -> { { name=string, is_dir=bool }, ... } | nil, err`
//! enumerates a directory non-recursively, skipping `.` / `..`. `is_dir`
//! follows symlinks (matches the convention `nefor.fs.is_dir` already
//! uses on this surface). Returns `(nil, err)` for missing path, not-a-
//! directory, or permission-denied so callers can branch on shape.
//!
//! `list_dir_physical(path)` returns raw name bytes and `kind` (`directory`,
//! `file`, or `other`), without following symlinks at the directory or entry
//! itself. It returns nil and an error when the directory cannot be opened.
//! `is_file` follows links, unlike `is_regular_file`. Both accept raw path
//! bytes, as does `is_dir`.
//!
//! `sha256_file` streams a regular file in process (no subprocess); symlinks
//! and special files are rejected. `is_regular_file` uses the same file kind.
//!
//! The TUI plugin's `plugins/nefor-tui/src/fs.rs` exposes a similarly-
//! named binding scoped to its own Lua VM. Engine-side actors
//! (read-only-tools, etc.) need their own copy here.

use std::ffi::{CString, OsStr};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{self as unix_fs, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use mlua::{Lua, Table, UserData, UserDataMethods};
use sha2::{Digest, Sha256};

use crate::paths::DataDir;

struct AppendFile(Option<fs::File>);

impl UserData for AppendFile {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method_mut("write", |_, this, bytes: mlua::String| {
            Ok(io_status(
                this.file()
                    .and_then(|file| file.write_all(&bytes.as_bytes())),
            ))
        });
        methods.add_method_mut("flush", |_, this, ()| {
            Ok(io_status(this.file().and_then(Write::flush)))
        });
        methods.add_method_mut("check_path", |_, this, path: String| {
            Ok(io_status(
                this.file()
                    .and_then(|file| check_path(file, Path::new(&path))),
            ))
        });
        methods.add_method_mut("sync", |_, this, path: String| {
            Ok(io_status(
                this.file()
                    .and_then(|file| sync_open_append(file, Path::new(&path))),
            ))
        });
        methods.add_method_mut("close", |_, this, ()| Ok(this.0.take().is_some()));
    }
}

impl AppendFile {
    fn file(&mut self) -> io::Result<&mut fs::File> {
        self.0
            .as_mut()
            .ok_or_else(|| io::Error::other("file is closed"))
    }
}

fn same_file(open: &fs::Metadata, named: &fs::Metadata) -> bool {
    open.dev() == named.dev() && open.ino() == named.ino()
}

fn check_path(file: &fs::File, path: &Path) -> io::Result<()> {
    let named = fs::symlink_metadata(path)?;
    if named.is_file() && same_file(&file.metadata()?, &named) {
        return Ok(());
    }
    Err(io::Error::other(
        "append path no longer names the open file",
    ))
}

fn sync_open_append(file: &fs::File, path: &Path) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let directory = fs::File::open(parent)?;
    check_path(file, path)?;
    file.sync_all()?;
    directory.sync_all()?;
    if !same_file(&directory.metadata()?, &fs::metadata(parent)?) {
        return Err(io::Error::other("append directory changed during sync"));
    }
    check_path(file, path)
}

fn io_status(result: io::Result<()>) -> (Option<bool>, Option<String>) {
    match result {
        Ok(()) => (Some(true), None),
        Err(err) => (None, Some(err.to_string())),
    }
}

// Verify through the append descriptor itself, with no create or truncate.
// This is an observation at acquisition, not an exclusion of other writers.
fn open_verified_append(
    path: &Path,
    prefix: Table,
) -> mlua::Result<(Option<AppendFile>, Option<String>)> {
    let mut file = match fs::OpenOptions::new().read(true).append(true).open(path) {
        Ok(file) => file,
        Err(err) => return Ok((None, Some(err.to_string()))),
    };
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Ok((None, Some("not a regular file".to_owned())));
    }
    let changed = || {
        (
            None,
            Some("file bytes changed before append acquisition".to_owned()),
        )
    };
    let mut buffer = [0; 8192];
    for value in prefix.sequence_values::<mlua::String>() {
        let bytes = value?;
        for part in bytes.as_bytes().chunks(buffer.len()) {
            let actual = &mut buffer[..part.len()];
            match file.read_exact(actual) {
                Ok(()) if actual == part => {}
                Ok(()) => return Ok(changed()),
                Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(changed()),
                Err(err) => return Ok((None, Some(err.to_string()))),
            }
        }
    }
    match file.read(&mut buffer[..1]) {
        Ok(0) => Ok((Some(AppendFile(Some(file))), None)),
        Ok(_) => Ok(changed()),
        Err(err) => Ok((None, Some(err.to_string()))),
    }
}

// A read-only scan produces evidence over the exact bytes returned to Lua.
// Verify those bytes through the eventual append descriptor in bounded steps.
// Like open_verified_append, this observes consistency, not a writer lock.
struct AppendScan {
    reader: BufReader<fs::File>,
    path: String,
    initial: fs::Metadata,
    total: u64,
    remaining: u64,
    digest: Sha256,
    verification: Option<(fs::File, Sha256, u64)>,
}

fn open_regular(path: &Path, append: bool) -> io::Result<fs::File> {
    let file = fs::OpenOptions::new()
        .read(true)
        .append(append)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    Ok(file)
}

fn same_version(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    same_file(a, b)
        && a.len() == b.len()
        && (a.mtime(), a.mtime_nsec(), a.ctime(), a.ctime_nsec())
            == (b.mtime(), b.mtime_nsec(), b.ctime(), b.ctime_nsec())
}

impl AppendScan {
    fn open(path: String) -> io::Result<Self> {
        let file = open_regular(Path::new(&path), false)?;
        let initial = file.metadata()?;
        let total = initial.len();
        Ok(Self {
            reader: BufReader::with_capacity(64 * 1024, file),
            path,
            initial,
            total,
            remaining: total,
            digest: Sha256::new(),
            verification: None,
        })
    }

    fn read_line(&mut self, line: &mut Vec<u8>) -> io::Result<()> {
        // Bound the read by the sampled end even if another process grows it.
        (&mut self.reader)
            .take(self.remaining)
            .read_until(b'\n', line)?;
        if line.is_empty() && self.remaining != 0 {
            return Err(io::Error::other("unexpected EOF before sampled file size"));
        }
        self.remaining -= line.len() as u64;
        self.digest.update(line);
        Ok(())
    }

    fn verify(&mut self) -> io::Result<(bool, Option<AppendFile>)> {
        let changed = || io::Error::other("file changed before append acquisition");
        if self.remaining != 0 {
            return Err(io::Error::other("file scan is incomplete"));
        }
        let path = Path::new(&self.path);
        if self.verification.is_none() {
            let file = open_regular(path, true)?;
            let metadata = file.metadata()?;
            if !same_version(&self.initial, &metadata) {
                return Err(changed());
            }
            self.verification = Some((file, Sha256::new(), self.total));
        }
        let (file, digest, remaining) = self.verification.as_mut().ok_or_else(changed)?;
        let mut bytes = [0; 64 * 1024];
        for _ in 0..4 {
            if *remaining == 0 {
                if file.read(&mut bytes[..1])? != 0 {
                    return Err(changed());
                }
                let metadata = file.metadata()?;
                // The path must still resolve to this file; a symlink to the
                // same inode is allowed. This check is not a lock.
                if !same_version(&self.initial, &metadata)
                    || !same_version(&metadata, &fs::metadata(path)?)
                    || digest.finalize_reset() != self.digest.clone().finalize()
                {
                    return Err(changed());
                }
                return Ok((
                    true,
                    self.verification
                        .take()
                        .map(|(file, _, _)| AppendFile(Some(file))),
                ));
            }
            let limit = (*remaining).min(bytes.len() as u64) as usize;
            let n = file.read(&mut bytes[..limit])?;
            if n == 0 {
                return Err(changed());
            }
            *remaining -= n as u64;
            digest.update(&bytes[..n]);
        }
        Ok((false, None))
    }
}

impl UserData for AppendScan {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_function("close", |_, scan: mlua::AnyUserData| {
            scan.take::<Self>()?;
            Ok(())
        });
        methods.add_method_mut("read_line", |lua, this, ()| {
            let mut line = Vec::new();
            match this.read_line(&mut line) {
                Ok(()) if line.is_empty() => Ok((None, None)),
                Ok(()) => Ok((Some(lua.create_string(line)?), None)),
                Err(err) => Ok((None, Some(err.to_string()))),
            }
        });
        methods.add_method_mut("verify_append", |_, this, ()| match this.verify() {
            Ok((done, writer)) => Ok((Some(done), writer, None)),
            Err(err) => Ok((None, None, Some(err.to_string()))),
        });
    }
}

/// Install `nefor.fs.*` onto `nefor_tbl`.
///
/// `data_dir` is the engine's canonical resolved data directory (CLI flag,
/// then `NEFOR_DATA_DIR`, then `XDG_DATA_HOME/nefor`). It's captured into
/// `nefor.fs.data_root()` so Lua reads the same value the engine resolved
/// at startup — without re-evaluating env vars on the Lua side (which
/// historically drifted: Lua-side helpers invented a `NEFOR_DATA_HOME`
/// the Rust resolver doesn't know about).
pub fn install_fs(lua: &Lua, nefor_tbl: &Table, data_dir: DataDir) -> mlua::Result<()> {
    let fs_tbl = lua.create_table()?;
    fs_tbl.set(
        "sync_file",
        lua.create_function(|_, path: String| {
            let path = std::path::Path::new(&path);
            let result = std::fs::File::open(path)
                .and_then(|file| file.sync_all())
                .and_then(|()| {
                    std::fs::File::open(
                        path.parent()
                            .filter(|p| !p.as_os_str().is_empty())
                            .unwrap_or_else(|| std::path::Path::new(".")),
                    )
                })
                .and_then(|directory| directory.sync_all());
            Ok(match result {
                Ok(()) => (true, None),
                Err(error) => (false, Some(error.to_string())),
            })
        })?,
    )?;

    fs_tbl.set(
        "open_append",
        lua.create_function(|_, path: String| {
            Ok(
                match fs::OpenOptions::new().append(true).create(true).open(path) {
                    Ok(file) => (Some(AppendFile(Some(file))), None),
                    Err(error) => (None, Some(error.to_string())),
                },
            )
        })?,
    )?;

    let data_root: PathBuf = data_dir.as_path().to_path_buf();
    let data_root_string = data_root.to_string_lossy().into_owned();
    fs_tbl.set(
        "data_root",
        lua.create_function(move |_, _: ()| Ok(data_root_string.clone()))?,
    )?;

    fs_tbl.set(
        "mkdir_p",
        lua.create_function(|lua, path: String| ok_or_err(lua, fs::create_dir_all(&path)))?,
    )?;

    fs_tbl.set(
        "temp_dir",
        lua.create_function(|_, parent: String| {
            match tempfile::Builder::new().prefix(".tmp-").tempdir_in(parent) {
                Ok(dir) => Ok((Some(dir.keep().to_string_lossy().into_owned()), None)),
                Err(err) => Ok((None, Some(err.to_string()))),
            }
        })?,
    )?;

    fs_tbl.set(
        "exists",
        lua.create_function(|_, path: String| Ok(Path::new(&path).exists()))?,
    )?;

    fs_tbl.set(
        "is_regular_file",
        lua.create_function(|_, path: mlua::String| {
            Ok(
                fs::symlink_metadata(OsStr::from_bytes(&path.as_bytes()))
                    .is_ok_and(|m| m.is_file()),
            )
        })?,
    )?;

    fs_tbl.set(
        "is_file",
        lua.create_function(|_, path: mlua::String| {
            Ok(Path::new(OsStr::from_bytes(&path.as_bytes())).is_file())
        })?,
    )?;

    fs_tbl.set(
        "is_executable",
        lua.create_function(|_, path: String| {
            let is_file = Path::new(&path).is_file();
            Ok(is_file
                && CString::new(path).is_ok_and(|path| {
                    // SAFETY: CString provides a valid, NUL-terminated path.
                    unsafe { libc::access(path.as_ptr(), libc::X_OK) == 0 }
                }))
        })?,
    )?;

    // Return a physical path only for an existing directory. Do not silently
    // widen an allowlist if its configured root is missing or not UTF-8.
    fs_tbl.set(
        "canonical_dir",
        lua.create_function(|_, path: String| {
            match fs::canonicalize(&path).and_then(|resolved| {
                if !fs::metadata(&resolved)?.is_dir() {
                    return Err(std::io::Error::other("not a directory"));
                }
                resolved
                    .into_os_string()
                    .into_string()
                    .map_err(|_| std::io::Error::other("canonical directory path is not UTF-8"))
            }) {
                Ok(resolved) => Ok((Some(resolved), None)),
                Err(err) => Ok((None, Some(err.to_string()))),
            }
        })?,
    )?;

    fs_tbl.set(
        "is_dir",
        lua.create_function(|_, path: mlua::String| {
            Ok(Path::new(OsStr::from_bytes(&path.as_bytes())).is_dir())
        })?,
    )?;

    fs_tbl.set(
        "is_symlink",
        lua.create_function(|_, path: String| {
            Ok(fs::symlink_metadata(&path)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false))
        })?,
    )?;

    fs_tbl.set(
        "read_link",
        lua.create_function(|_, path: String| match fs::read_link(&path) {
            Ok(target) => Ok(Some(target.to_string_lossy().into_owned())),
            Err(_) => Ok(None),
        })?,
    )?;

    fs_tbl.set(
        "symlink",
        lua.create_function(|lua, (target, link_path): (String, String)| {
            ok_or_err(lua, unix_fs::symlink(&target, &link_path))
        })?,
    )?;

    fs_tbl.set(
        "remove",
        lua.create_function(|lua, path: String| {
            // remove_file handles symlinks too. For real directories use
            // a separate caller (none of pm's call-sites need it).
            ok_or_err(lua, fs::remove_file(&path))
        })?,
    )?;

    fs_tbl.set(
        "remove_dir_all",
        lua.create_function(|lua, path: String| ok_or_err(lua, fs::remove_dir_all(&path)))?,
    )?;

    fs_tbl.set(
        "read",
        lua.create_function(|lua, path: mlua::Value| {
            let mlua::Value::String(path) = path else {
                return Err(mlua::Error::RuntimeError(
                    "nefor.fs.read: expected a string path".into(),
                ));
            };
            match fs::read(&*path.to_str()?) {
                Ok(content) => Ok((Some(lua.create_string(content)?), None)),
                Err(error) => Ok((None, Some(error.to_string()))),
            }
        })?,
    )?;

    fs_tbl.set(
        "open_append_scan",
        lua.create_function(|_, path: String| match AppendScan::open(path) {
            Ok(scan) => {
                let total = scan.total;
                Ok((Some(scan), Some(total), None))
            }
            Err(err) => Ok((None, None, Some(err.to_string()))),
        })?,
    )?;

    fs_tbl.set(
        "open_verified_append",
        lua.create_function(|_, (path, contents): (String, Table)| {
            open_verified_append(Path::new(&path), contents)
        })?,
    )?;

    fs_tbl.set(
        "create_file",
        lua.create_function(|lua, (path, content): (String, mlua::String)| {
            let path = Path::new(&path);
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            // Stage the bytes so a failed write cannot leave a partial destination.
            let result = (|| {
                use std::os::unix::fs::PermissionsExt;
                let mut file = tempfile::Builder::new()
                    .permissions(fs::Permissions::from_mode(0o666))
                    .tempfile_in(parent)?;
                file.write_all(&content.as_bytes())?;
                file.persist_noclobber(path).map_err(|err| err.error)?;
                Ok(())
            })();
            ok_or_err(lua, result)
        })?,
    )?;

    fs_tbl.set(
        "sha256_file",
        lua.create_function(|_, path: String| {
            let result = (|| {
                // Reject special files rather than blocking on a FIFO.
                if !fs::symlink_metadata(&path)?.is_file() {
                    return Err(io::Error::other("expected a regular file"));
                }
                let mut digest = Sha256::new();
                io::copy(&mut fs::File::open(&path)?, &mut digest)?;
                Ok(format!("{:x}", digest.finalize()))
            })();
            Ok(match result {
                Ok(digest) => (Some(digest), None),
                Err(err) => (None, Some(format!("nefor.fs.sha256_file({path:?}): {err}"))),
            })
        })?,
    )?;

    fs_tbl.set(
        "write_file",
        lua.create_function(|lua, (path, content): (String, String)| {
            ok_or_err(lua, fs::write(&path, content))
        })?,
    )?;

    fs_tbl.set(
        "list_dir",
        lua.create_function(|lua, path: String| {
            let read_dir = match fs::read_dir(&path) {
                Ok(rd) => rd,
                Err(e) => {
                    let err = lua.create_string(format!("nefor.fs.list_dir({path:?}): {e}"))?;
                    return Ok((mlua::Value::Nil, mlua::Value::String(err)));
                }
            };
            let out = lua.create_table()?;
            let mut i = 0i64;
            for entry in read_dir {
                let entry = match entry {
                    Ok(e) => e,
                    Err(e) => {
                        tracing::warn!(target: "nefor::fs", error = %e, "skip readdir entry");
                        continue;
                    }
                };
                let name_os = entry.file_name();
                let name = match name_os.to_str() {
                    Some(s) => s.to_owned(),
                    None => {
                        tracing::warn!(
                            target: "nefor::fs",
                            name = ?name_os,
                            "skip non-UTF-8 file name"
                        );
                        continue;
                    }
                };
                // fs::metadata follows symlinks so a symlink-to-dir
                // reports is_dir=true, matching the engine's existing
                // nefor.fs.is_dir convention.
                let is_dir = fs::metadata(entry.path())
                    .map(|m| m.is_dir())
                    .unwrap_or(false);
                let rec = lua.create_table()?;
                rec.set("name", name)?;
                rec.set("is_dir", is_dir)?;
                i += 1;
                out.set(i, rec)?;
            }
            Ok((mlua::Value::Table(out), mlua::Value::Nil))
        })?,
    )?;

    fs_tbl.set(
        "list_dir_physical",
        lua.create_function(|lua, path: mlua::String| {
            let bytes = path.as_bytes();
            // A trailing slash asks the OS to follow the last component.
            let end = bytes
                .iter()
                .rposition(|&b| b != b'/')
                .map_or(bytes.len().min(1), |i| i + 1);
            let path = Path::new(OsStr::from_bytes(&bytes[..end]));
            let entries = match fs::symlink_metadata(path).and_then(|meta| {
                if !meta.is_dir() {
                    return Err(io::Error::other("not a physical directory"));
                }
                fs::read_dir(path)
            }) {
                Ok(entries) => entries,
                Err(err) => return Ok((None, Some(err.to_string()))),
            };
            let records = lua.create_table()?;
            for entry in entries.flatten() {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let record = lua.create_table()?;
                record.set("name", lua.create_string(entry.file_name().as_bytes())?)?;
                record.set(
                    "kind",
                    if kind.is_dir() {
                        "directory"
                    } else if kind.is_file() {
                        "file"
                    } else {
                        "other"
                    },
                )?;
                records.raw_push(record)?;
            }
            Ok((Some(records), None))
        })?,
    )?;

    nefor_tbl.set("fs", fs_tbl)?;
    Ok(())
}

fn ok_or_err(lua: &Lua, result: std::io::Result<()>) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    match result {
        Ok(()) => {
            t.set("ok", true)?;
        }
        Err(e) => {
            t.set("ok", false)?;
            t.set("error", e.to_string())?;
        }
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Lua {
        setup_with_data_dir(PathBuf::from("/var/empty/nefor-test-data-dir"))
    }

    fn setup_with_data_dir(data_dir: PathBuf) -> Lua {
        let lua = Lua::new();
        let nefor = lua.create_table().unwrap();
        install_fs(&lua, &nefor, DataDir::new(data_dir)).unwrap();
        lua.globals().set("nefor", nefor).unwrap();
        lua
    }

    #[test]
    fn data_root_returns_engine_resolved_path() {
        let lua = setup_with_data_dir(PathBuf::from("/some/explicit/data"));
        let got: String = lua.load("return nefor.fs.data_root()").eval().unwrap();
        assert_eq!(got, "/some/explicit/data");
    }

    #[test]
    fn append_scan_verifies_across_steps_and_rejects_replaced_or_changed_files() {
        let tmp = tempfile::tempdir().unwrap();
        let active = tmp.path().join("active");
        fs::create_dir(&active).unwrap();
        let path = active.join("file");
        let bytes = b"alpha\n".repeat(60_000);
        let scan_file = || {
            let mut scan = AppendScan::open(path.to_str().unwrap().to_owned()).unwrap();
            let mut line = Vec::new();
            while scan.remaining != 0 {
                line.clear();
                scan.read_line(&mut line).unwrap();
                assert_eq!(line, b"alpha\n");
            }
            scan
        };
        fs::write(&path, &bytes).unwrap();
        let mut scan = scan_file();
        assert!(!scan.verify().unwrap().0);
        let (done, writer) = scan.verify().unwrap();
        assert!(done);
        writer
            .unwrap()
            .file()
            .unwrap()
            .write_all(b"beta\n")
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), [&bytes[..], b"beta\n"].concat());

        fs::write(&path, &bytes).unwrap();
        let mut scan = scan_file();
        assert!(!scan.verify().unwrap().0);
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .write_all(b"omega\n")
            .unwrap();
        assert!(scan.verify().is_err());
        assert_eq!(&fs::read(&path).unwrap()[..6], b"omega\n");

        fs::write(&path, &bytes).unwrap();
        let mut scan = scan_file();
        fs::rename(&path, tmp.path().join("original")).unwrap();
        fs::write(&path, &bytes).unwrap();
        assert!(scan.verify().is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);

        let mut scan = AppendScan::open(path.to_str().unwrap().to_owned()).unwrap();
        // Truncate before the reader buffers any of the sampled bytes.
        fs::write(&path, b"alpha\n").unwrap();
        let mut line = Vec::new();
        scan.read_line(&mut line).unwrap();
        assert_eq!(line, b"alpha\n");
        line.clear();
        let error = scan.read_line(&mut line).unwrap_err();
        assert_eq!(error.to_string(), "unexpected EOF before sampled file size");
        assert!(scan.verify().is_err());

        fs::write(&path, &bytes).unwrap();
        let mut scan = scan_file();
        assert!(!scan.verify().unwrap().0);
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"beta\n")
            .unwrap();
        assert!(scan.verify().is_err());
        assert_eq!(fs::read(&path).unwrap(), [&bytes[..], b"beta\n"].concat());

        fs::write(&path, &bytes).unwrap();
        let mut scan = scan_file();
        assert!(!scan.verify().unwrap().0);
        // Replace the named path without renaming the verifier's file itself.
        let retired = tmp.path().join("retired");
        fs::rename(&active, &retired).unwrap();
        fs::create_dir(&active).unwrap();
        fs::write(&path, &bytes).unwrap();
        assert!(scan.verify().is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(fs::read(retired.join("file")).unwrap(), bytes);
    }

    #[test]
    fn verified_append_requires_same_complete_bytes_and_never_creates() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("file");
        let lua = setup();
        lua.globals().set("path", path.to_str().unwrap()).unwrap();
        lua.load(r#"assert(not nefor.fs.open_verified_append(path, {}))"#)
            .exec()
            .unwrap();
        assert!(!path.exists());
        fs::write(&path, b"alpha\nbeta\n").unwrap();
        lua.load(
            r#"
            local open = nefor.fs.open_verified_append
            assert(not open(path, {"alpha\n"}))
            assert(not open(path, {"alpha\n", "xxxx\n"}))
            assert(not open(path, {"alpha\n", "beta\n", "more"}))
        "#,
        )
        .exec()
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"alpha\nbeta\n");
        lua.load(
            r#"
            local f = assert(nefor.fs.open_verified_append(path, {"alpha\n", "beta\n"}))
            assert(f:write("again\n"))
            assert(f:flush())
            assert(f:close())
            assert(not f:write("too late"))
        "#,
        )
        .exec()
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"alpha\nbeta\nagain\n");
    }

    #[test]
    fn open_append_sync_rejects_replaced_journal_even_with_identical_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("journal");
        let orphan = tmp.path().join("old-journal");
        let lua = setup();
        lua.globals().set("path", path.to_str().unwrap()).unwrap();
        lua.load(
            r#"
            writer = assert(nefor.fs.open_append(path))
            assert(writer:check_path(path))
            assert(writer:write("prefix\n"))
            assert(writer:flush())
            assert(writer:sync(path))
        "#,
        )
        .exec()
        .unwrap();
        fs::rename(&path, &orphan).unwrap();
        fs::copy(&orphan, &path).unwrap();
        lua.load(
            r#"
            assert(not writer:check_path(path))
            assert(not writer:sync(path))
            assert(writer:close())
            assert(not writer:sync(path))
        "#,
        )
        .exec()
        .unwrap();
        assert_eq!(fs::read(path).unwrap(), b"prefix\n");
        assert_eq!(fs::read(orphan).unwrap(), b"prefix\n");
    }

    #[test]
    fn mkdir_p_creates_nested_dirs_and_is_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let nested = tmp.path().join("a/b/c");
        let lua = setup();
        let ok1: bool = lua
            .load(format!(
                r#"return nefor.fs.mkdir_p("{}").ok"#,
                nested.display()
            ))
            .eval()
            .unwrap();
        assert!(ok1);
        assert!(nested.is_dir());
        let ok2: bool = lua
            .load(format!(
                r#"return nefor.fs.mkdir_p("{}").ok"#,
                nested.display()
            ))
            .eval()
            .unwrap();
        assert!(ok2, "mkdir_p must be idempotent");
    }

    #[test]
    fn temp_dir_creates_distinct_owned_directories_under_explicit_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("install parent");
        fs::create_dir(&parent).unwrap();
        let lua = setup();
        lua.globals()
            .set("parent", parent.to_str().unwrap())
            .unwrap();
        let (first, second): (String, String) = lua
            .load("return (nefor.fs.temp_dir(parent)), (nefor.fs.temp_dir(parent))")
            .eval()
            .unwrap();
        assert_ne!(first, second);
        for path in [&first, &second] {
            let path = Path::new(path);
            assert_eq!(path.parent(), Some(parent.as_path()));
            assert!(path.is_dir());
            assert_eq!(fs::read_dir(path).unwrap().count(), 0);
        }
        let (path, error): (Option<String>, String) = lua
            .load("return nefor.fs.temp_dir(parent .. '/missing')")
            .eval()
            .unwrap();
        assert!(path.is_none());
        assert!(error.contains("missing"));
        assert!(!parent.join("missing").exists());
    }

    #[test]
    fn canonical_dir_follows_symlinks_before_dotdot_and_rejects_non_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        fs::create_dir_all(real.join("child")).unwrap();
        fs::write(real.join("file"), "not a directory").unwrap();
        unix_fs::symlink(real.join("child"), tmp.path().join("alias")).unwrap();
        let lua = setup();
        let resolver: mlua::Function = lua.load("return nefor.fs.canonical_dir").eval().unwrap();
        let (resolved, err): (Option<String>, Option<String>) = resolver
            .call(tmp.path().join("alias/..").to_str().unwrap())
            .unwrap();
        assert_eq!(resolved.as_deref(), real.canonicalize().unwrap().to_str());
        assert!(err.is_none());
        for path in [real.join("file"), real.join("missing")] {
            let (resolved, err): (Option<String>, Option<String>) =
                resolver.call(path.to_str().unwrap()).unwrap();
            assert!(resolved.is_none());
            assert!(err.is_some());
        }
    }

    #[test]
    fn exists_and_is_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("file.txt");
        std::fs::write(&f, "x").unwrap();
        let lua = setup();
        let (exists, is_dir): (bool, bool) = lua
            .load(format!(
                r#"return nefor.fs.exists("{0}"), nefor.fs.is_dir("{0}")"#,
                f.display()
            ))
            .eval()
            .unwrap();
        assert!(exists);
        assert!(!is_dir);
        let dir_is_dir: bool = lua
            .load(format!(
                r#"return nefor.fs.is_dir("{}")"#,
                tmp.path().display()
            ))
            .eval()
            .unwrap();
        assert!(dir_is_dir);
    }

    #[test]
    fn symlink_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let link = tmp.path().join("link");
        let lua = setup();
        let ok: bool = lua
            .load(format!(
                r#"return nefor.fs.symlink("{}", "{}").ok"#,
                target.display(),
                link.display()
            ))
            .eval()
            .unwrap();
        assert!(ok);
        let is_link: bool = lua
            .load(format!(
                r#"return nefor.fs.is_symlink("{}")"#,
                link.display()
            ))
            .eval()
            .unwrap();
        assert!(is_link);
        let read: Option<String> = lua
            .load(format!(
                r#"return nefor.fs.read_link("{}")"#,
                link.display()
            ))
            .eval()
            .unwrap();
        assert_eq!(read.as_deref(), Some(target.to_string_lossy().as_ref()));
    }

    #[test]
    fn remove_deletes_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("real");
        std::fs::create_dir(&target).unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let lua = setup();
        let ok: bool = lua
            .load(format!(
                r#"return nefor.fs.remove("{}").ok"#,
                link.display()
            ))
            .eval()
            .unwrap();
        assert!(ok);
        assert!(!link.exists() && !link.is_symlink());
        assert!(target.exists(), "remove must not touch symlink target");
    }

    #[test]
    fn read_write_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("hello.txt");
        let lua = setup();
        let ok: bool = lua
            .load(format!(
                r#"return nefor.fs.write_file("{}", "hello world").ok"#,
                path.display()
            ))
            .eval()
            .unwrap();
        assert!(ok);
        let content: String = lua
            .load(format!(r#"return nefor.fs.read("{}")"#, path.display()))
            .eval()
            .unwrap();
        assert_eq!(content, "hello world");
    }

    #[test]
    fn read_preserves_raw_bytes_and_empty_files() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("file");
        let lua = setup();
        lua.globals().set("path", path.to_str().unwrap()).unwrap();
        for bytes in [b"\x00\xff\r\n".as_slice(), b""] {
            fs::write(&path, bytes).unwrap();
            let (content, error): (mlua::String, mlua::Value) =
                lua.load("return nefor.fs.read(path)").eval().unwrap();
            assert_eq!(content.as_bytes().as_ref(), bytes);
            assert!(matches!(error, mlua::Value::Nil));
        }
    }

    #[test]
    fn read_returns_nil_and_io_error_for_missing_path_and_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let lua = setup();
        for path in [tmp.path().join("missing"), tmp.path().to_path_buf()] {
            lua.globals().set("path", path.to_str().unwrap()).unwrap();
            let (value, error): (mlua::Value, String) =
                lua.load("return nefor.fs.read(path)").eval().unwrap();
            assert!(matches!(value, mlua::Value::Nil));
            assert_eq!(error, fs::read(path).unwrap_err().to_string());
        }
    }

    #[test]
    fn read_requires_an_explicit_string_path() {
        setup()
            .load(
                r#"
                assert(not pcall(nefor.fs.read))
                for _, value in ipairs({false, 42, {}}) do
                    assert(not pcall(nefor.fs.read, value))
                end
                "#,
            )
            .exec()
            .unwrap();
    }

    #[test]
    fn list_dir_returns_entries_with_dir_flag() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("sub")).unwrap();
        std::fs::write(tmp.path().join("file.txt"), "x").unwrap();
        std::fs::write(tmp.path().join(".hidden"), "y").unwrap();
        let lua = setup();
        lua.globals()
            .set("test_path", tmp.path().to_str().unwrap())
            .unwrap();
        let ok: bool = lua
            .load(
                r#"
                local entries, err = nefor.fs.list_dir(test_path)
                if err ~= nil then return false end
                local by_name = {}
                for _, e in ipairs(entries) do by_name[e.name] = e end
                return by_name["sub"]      and by_name["sub"].is_dir == true
                   and by_name["file.txt"] and by_name["file.txt"].is_dir == false
                   and by_name[".hidden"]  and by_name[".hidden"].is_dir == false
                "#,
            )
            .eval()
            .unwrap();
        assert!(ok);
    }

    #[test]
    fn list_dir_missing_path_returns_nil_and_error() {
        let lua = setup();
        let (entries_is_nil, err_is_string): (bool, bool) = lua
            .load(
                r#"
                local entries, err = nefor.fs.list_dir("/nope/not/a/path/here")
                return entries == nil, type(err) == "string"
                "#,
            )
            .eval()
            .unwrap();
        assert!(entries_is_nil);
        assert!(err_is_string);
    }

    #[test]
    fn list_dir_skips_dot_and_dotdot() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a"), "x").unwrap();
        let lua = setup();
        lua.globals()
            .set("test_path", tmp.path().to_str().unwrap())
            .unwrap();
        let has_dot: bool = lua
            .load(
                r#"
                for _, e in ipairs(nefor.fs.list_dir(test_path)) do
                  if e.name == "." or e.name == ".." then return true end
                end
                return false
                "#,
            )
            .eval()
            .unwrap();
        assert!(!has_dot);
    }

    #[test]
    fn list_dir_follows_symlink_to_dir() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("real-dir")).unwrap();
        unix_fs::symlink(tmp.path().join("real-dir"), tmp.path().join("link-to-dir")).unwrap();
        let lua = setup();
        lua.globals()
            .set("test_path", tmp.path().to_str().unwrap())
            .unwrap();
        let link_reports_dir: bool = lua
            .load(
                r#"
                for _, e in ipairs(nefor.fs.list_dir(test_path)) do
                  if e.name == "link-to-dir" then return e.is_dir end
                end
                return false
                "#,
            )
            .eval()
            .unwrap();
        assert!(link_reports_dir, "symlink-to-dir should report is_dir=true");
    }
}
