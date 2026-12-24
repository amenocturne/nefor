use mlua::Lua;
use nefor_lua_executor::{lua::bindings::fs::install_fs, paths::DataDir};
use std::{
    fs,
    os::unix::fs as unix_fs,
    path::{Path, PathBuf},
};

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
