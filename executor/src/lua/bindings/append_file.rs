//! The files `nefor.fs` opens to add to them, such as a session's journal.

use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};

use mlua::{Lua, Table, UserData, UserDataMethods};

use super::fs::{folder_of, or_reason, true_or_reason, LuaPath};

/// Nothing once it is closed.
pub(super) struct AppendFile(Option<fs::File>);

const CLOSED: &str = "file is closed";

type Opened = mlua::Result<Result<AppendFile, String>>;

pub(super) fn open_append(_: &Lua, LuaPath(path): LuaPath) -> Opened {
    let file = fs::OpenOptions::new().append(true).create(true).open(path);
    Ok(or_reason(file.map(|file| AppendFile(Some(file)))))
}

pub(super) fn open_verified_append(_: &Lua, (LuaPath(path), chunks): (LuaPath, Table)) -> Opened {
    Ok(or_reason(open_verified(&path, &chunks)))
}

/// Open a file only if it consists of these bytes, one chunk after another. The
/// check reads through the same open file, so another file at that path can't
/// pass for it. Somebody else may still write to it later.
fn open_verified(path: &Path, chunks: &Table) -> io::Result<AppendFile> {
    let changed = || io::Error::other("file bytes changed before append acquisition");
    let mut file = fs::OpenOptions::new().read(true).append(true).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let mut buffer = [0; 8192];
    for chunk in chunks.sequence_values::<mlua::String>() {
        for part in chunk
            .map_err(io::Error::other)?
            .as_bytes()
            .chunks(buffer.len())
        {
            let read = &mut buffer[..part.len()];
            match file.read_exact(read) {
                Ok(()) if read == part => {}
                Err(error) if error.kind() != io::ErrorKind::UnexpectedEof => return Err(error),
                _ => return Err(changed()),
            }
        }
    }
    if file.read(&mut buffer[..1])? > 0 {
        return Err(changed());
    }
    Ok(AppendFile(Some(file)))
}

impl UserData for AppendFile {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method_mut("write", |_, this, bytes: mlua::String| {
            Ok(this.with(|file| file.write_all(&bytes.as_bytes())))
        });
        methods.add_method_mut("flush", |_, this, ()| Ok(this.with(Write::flush)));
        methods.add_method_mut("check_path", |_, this, LuaPath(path)| {
            Ok(this.with(|file| check_path(file, &path)))
        });
        methods.add_method_mut("sync", |_, this, LuaPath(path)| {
            Ok(this.with(|file| sync(file, &path)))
        });
        methods.add_method_mut("close", |_, this, ()| {
            Ok(this.0.take().map(|_| true).ok_or(CLOSED))
        });
    }
}

impl AppendFile {
    /// True, or nil and the reason.
    fn with(&mut self, act: impl FnOnce(&mut fs::File) -> io::Result<()>) -> Result<bool, String> {
        let file = self.0.as_mut().ok_or(CLOSED)?;
        true_or_reason(act(file))
    }
}

fn same_file(one: &fs::Metadata, other: &fs::Metadata) -> bool {
    one.dev() == other.dev() && one.ino() == other.ino()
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

/// Wait until the disk has the file and its name. The path is checked before
/// and after, because another file may take its place meanwhile.
fn sync(file: &fs::File, path: &Path) -> io::Result<()> {
    let folder = fs::File::open(folder_of(path))?;
    check_path(file, path)?;
    file.sync_all()?;
    folder.sync_all()?;
    if !same_file(&folder.metadata()?, &fs::metadata(folder_of(path))?) {
        return Err(io::Error::other("append directory changed during sync"));
    }
    check_path(file, path)
}
