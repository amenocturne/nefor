//! `nefor.fs`: files and folders. A question about a path is answered with a
//! boolean, a change with `{ ok, error }`, and anything else with the value, or
//! nil and the reason.

use std::{
    ffi::{CString, OsStr},
    fs,
    io::{self, Write},
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use mlua::{BString, FromLua, IntoLuaMulti, Lua, Table, Value};

use super::append_file::{open_append, open_verified_append};
use crate::paths::DataDir;

pub fn install_fs(lua: &Lua, nefor: &Table, data_dir: DataDir) -> mlua::Result<()> {
    let table = lua.create_table()?;
    let data_dir = data_dir.as_path().to_string_lossy().into_owned();
    table.set(
        "data_root",
        lua.create_function(move |_, ()| Ok(data_dir.clone()))?,
    )?;

    let ask = |name, answer: fn(&Path) -> bool| about_path(lua, &table, name, answer);
    ask("exists", Path::exists)?;
    ask("is_file", Path::is_file)?;
    ask("is_regular_file", |path| {
        fs::symlink_metadata(path).is_ok_and(|about| about.is_file())
    })?;
    ask("is_dir", Path::is_dir)?;
    ask("is_symlink", Path::is_symlink)?;
    ask("is_executable", is_executable)?;

    let change = |name, change: fn(&Path) -> io::Result<()>| {
        about_path(lua, &table, name, move |path| Changed(change(path)))
    };
    change("mkdir_p", |path| fs::create_dir_all(path))?;
    change("remove_dir_all", |path| fs::remove_dir_all(path))?;
    let write = |name, write: fn(&Path, &[u8]) -> io::Result<()>| {
        let write =
            lua.create_function(move |_, (LuaPath(path), content): (_, mlua::String)| {
                Ok(Changed(write(&path, &content.as_bytes())))
            })?;
        table.set(name, write)
    };
    write("create_file", create_file)?;
    write("write_file", |path, content| fs::write(path, content))?;

    about_path(lua, &table, "canonical_dir", |path| {
        or_reason(canonical_dir(path))
    })?;
    about_path(lua, &table, "temp_dir", |parent| {
        or_reason(temp_dir(parent))
    })?;
    about_path(lua, &table, "read", |path| {
        or_reason(fs::read(path)).map(BString::from)
    })?;
    table.set("list_dir", lua.create_function(list_dir)?)?;
    table.set("list_dir_physical", lua.create_function(list_dir_physical)?)?;
    table.set("open_append", lua.create_function(open_append)?)?;
    table.set(
        "open_verified_append",
        lua.create_function(open_verified_append)?,
    )?;
    nefor.set("fs", table)
}

fn about_path<R: IntoLuaMulti>(
    lua: &Lua,
    table: &Table,
    name: &str,
    function: impl Fn(&Path) -> R + Send + 'static,
) -> mlua::Result<()> {
    let function = lua.create_function(move |_, LuaPath(path)| Ok(function(&path)))?;
    table.set(name, function)
}

/// Any bytes, since a file name need not be UTF-8. A number is a mistake.
pub(super) struct LuaPath(pub(super) PathBuf);

impl FromLua for LuaPath {
    fn from_lua(value: Value, _: &Lua) -> mlua::Result<Self> {
        match value {
            Value::String(path) => Ok(Self(OsStr::from_bytes(&path.as_bytes()).into())),
            other => Err(mlua::Error::runtime(format!(
                "expected a path as a string (got {})",
                other.type_name()
            ))),
        }
    }
}

/// `{ ok = true }`, or `{ ok = false, error = reason }`.
struct Changed(io::Result<()>);

impl IntoLuaMulti for Changed {
    fn into_lua_multi(self, lua: &Lua) -> mlua::Result<mlua::MultiValue> {
        let changed = lua.create_table()?;
        changed.set("ok", self.0.is_ok())?;
        changed.set("error", self.0.err().map(|error| error.to_string()))?;
        changed.into_lua_multi(lua)
    }
}

/// As mlua returns it: the value, or nil and the reason.
pub(super) fn or_reason<T>(result: io::Result<T>) -> Result<T, String> {
    result.map_err(|error| error.to_string())
}

fn is_executable(path: &Path) -> bool {
    let Ok(name) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: the name is a valid string that ends with a zero.
    path.is_file() && unsafe { libc::access(name.as_ptr(), libc::X_OK) } == 0
}

/// Fails for a path that is missing or not UTF-8, so that a list of allowed
/// folders never gets another folder than the one it names.
fn canonical_dir(path: &Path) -> io::Result<String> {
    let path = path.canonicalize()?;
    if !path.is_dir() {
        return Err(io::Error::other("not a directory"));
    }
    path.into_os_string()
        .into_string()
        .map_err(|_| io::Error::other("canonical directory path is not UTF-8"))
}

fn temp_dir(parent: &Path) -> io::Result<String> {
    let folder = tempfile::Builder::new()
        .prefix(".tmp-")
        .tempdir_in(parent)?;
    Ok(folder.keep().to_string_lossy().into_owned())
}

/// Write the file elsewhere first, so that a failed write leaves no half of it.
fn create_file(path: &Path, content: &[u8]) -> io::Result<()> {
    let mut file = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o666))
        .tempfile_in(folder_of(path))?;
    file.write_all(content)?;
    file.persist_noclobber(path).map_err(|error| error.error)?;
    Ok(())
}

pub(super) fn folder_of(path: &Path) -> &Path {
    path.parent()
        .filter(|folder| !folder.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn list_dir(lua: &Lua, LuaPath(path): LuaPath) -> mlua::Result<Result<Table, String>> {
    let entries = match fs::read_dir(&path) {
        Ok(entries) => entries,
        Err(error) => return Ok(Err(format!("nefor.fs.list_dir({path:?}): {error}"))),
    };
    let list = lua.create_table()?;
    for entry in entries {
        let name = entry.map_err(|error| error.to_string()).and_then(|entry| {
            match entry.file_name().into_string() {
                Ok(name) => Ok((name, entry)),
                Err(name) => Err(format!("{name:?} is not UTF-8")),
            }
        });
        let (name, entry) = match name {
            Ok(entry) => entry,
            Err(why) => {
                tracing::warn!(target: "nefor::fs", folder = ?path, why, "skipped a file");
                continue;
            }
        };
        // Follows links, as `is_dir` does.
        let about = fs::metadata(entry.path()).ok();
        let record = lua.create_table()?;
        record.set("name", name)?;
        record.set("is_dir", about.as_ref().is_some_and(fs::Metadata::is_dir))?;
        let modified = about.and_then(|about| about.modified().ok());
        record.set(
            "modified_at",
            modified.map(|at| match at.duration_since(UNIX_EPOCH) {
                Ok(after) => after.as_secs_f64(),
                Err(before) => -before.duration().as_secs_f64(),
            }),
        )?;
        list.raw_push(record)?;
    }
    Ok(Ok(list))
}

fn list_dir_physical(lua: &Lua, LuaPath(path): LuaPath) -> mlua::Result<Result<Table, String>> {
    // With a slash at its end, the path of a link would mean what it points to.
    let bytes = path.as_os_str().as_bytes();
    let end = bytes
        .iter()
        .rposition(|&byte| byte != b'/')
        .map_or(bytes.len().min(1), |last| last + 1);
    let path = Path::new(OsStr::from_bytes(&bytes[..end]));
    let entries = fs::symlink_metadata(path).and_then(|about| {
        if !about.is_dir() {
            return Err(io::Error::other("not a physical directory"));
        }
        fs::read_dir(path)
    });
    let entries = match entries {
        Ok(entries) => entries,
        Err(error) => return Ok(Err(error.to_string())),
    };
    let list = lua.create_table()?;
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
        list.raw_push(record)?;
    }
    Ok(Ok(list))
}
