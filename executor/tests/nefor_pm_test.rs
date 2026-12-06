//! Tests for `lua/nefor-pm/init.lua`.
//!
//! Trusted Lua VMs load the prepared native dependency closure. Package
//! operations drive `nefor.engine.exec` and `nefor.fs.*` synchronously;
//! concurrency regressions use separate OS processes as advisory-lock owners.

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use mlua::{Lua, Value};

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

/// Resolve `<repo-root>/lua/`. CARGO_MANIFEST_DIR points at engine/,
/// so we walk up one level.
fn lua_dir() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .expect("repo root is one level above engine")
        .join("lua")
}

/// Install the bare minimum `nefor.*` surface the pm module needs to load
/// without errors:
///   - `nefor.json` (encode/decode)
///   - `nefor.engine.exec` (used at install time)
///   - `nefor.fs.*` (used at install time and for lockfile IO)
fn install_nefor(lua: &Lua) -> mlua::Result<()> {
    let nefor = lua.create_table()?;
    nefor_lua_executor::lua::bindings::install_json(lua, &nefor)?;
    let engine = lua.create_table()?;
    nefor_lua_executor::lua::bindings::install_exec(lua, &engine)?;
    nefor.set("engine", engine)?;
    // pm's data_root() now delegates to `nefor.fs.data_root()` — capture
    // the resolved value from NEFOR_DATA_DIR (the DataDirGuard sets it
    // before constructing this VM). When unset, the resolver falls back
    // to XDG/HOME, but pm tests always pin the env so the unset branch
    // is moot here.
    let data_dir_path = std::env::var("NEFOR_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/var/empty/nefor-pm-test-data"));
    nefor_lua_executor::lua::bindings::install_fs(
        lua,
        &nefor,
        nefor_lua_executor::paths::DataDir::new(data_dir_path),
    )?;
    lua.globals().set("nefor", nefor)?;
    Ok(())
}

fn set_pm_on_path(lua: &Lua) -> mlua::Result<()> {
    let dir = lua_dir();
    // `require("nefor-pm")` looks under <dir>/nefor-pm/init.lua via the
    // `?/init.lua` pattern. The `?.lua` pattern is in for sibling modules.
    let script = format!(
        r#"package.path = "{0}/?.lua;{0}/?/init.lua;" .. package.path"#,
        dir.display()
    );
    lua.load(&script).exec()?;
    let dependencies = std::env::var_os("NEFOR_LUA_DEPENDENCIES_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dir.parent()
                .expect("repo root")
                .join("target/lua-dependencies")
        });
    lua.globals().set(
        "pm_test_dependencies",
        dependencies.to_string_lossy().as_ref(),
    )?;
    lua.load(
        r#"
      package.path = pm_test_dependencies .. "/share/lua/5.4/?.lua;"
        .. pm_test_dependencies .. "/share/lua/5.4/?/init.lua;" .. package.path
      package.cpath = pm_test_dependencies .. "/lib/lua/5.4/?.so;" .. package.cpath
    "#,
    )
    .exec()
}

/// Lua + nefor table + pm on package.path. Caller still has to `require("nefor-pm")`.
fn lua_with_pm() -> Lua {
    // These trusted fixtures exercise the pinned native POSIX dependency.
    let lua = unsafe { Lua::unsafe_new() };
    install_nefor(&lua).expect("install nefor surface");
    set_pm_on_path(&lua).expect("pm on path");
    lua.load("require('posix.fcntl'); require('posix.stdio')")
        .exec()
        .expect("prepare pinned Lua dependencies with just prepare-distribution-lua-dependencies");
    lua
}

/// Process-global lock to serialise tests that mutate NEFOR_DATA_DIR.
static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Scoped data-dir override. Sets NEFOR_DATA_DIR + unsets XDG_DATA_HOME
/// so the resolver lands on the tempdir deterministically. nefor-pm's
/// data_root() now delegates to `nefor.fs.data_root()` which is also
/// captured from this same env var at install time (see `install_nefor`).
struct DataDirGuard {
    prev_data_dir: Option<String>,
    prev_xdg: Option<String>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl DataDirGuard {
    fn new(path: &std::path::Path) -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev_data_dir = std::env::var("NEFOR_DATA_DIR").ok();
        let prev_xdg = std::env::var("XDG_DATA_HOME").ok();
        std::env::set_var("NEFOR_DATA_DIR", path);
        std::env::remove_var("XDG_DATA_HOME");
        Self {
            prev_data_dir,
            prev_xdg,
            _lock: lock,
        }
    }
}

impl Drop for DataDirGuard {
    fn drop(&mut self) {
        match self.prev_data_dir.as_deref() {
            Some(v) => std::env::set_var("NEFOR_DATA_DIR", v),
            None => std::env::remove_var("NEFOR_DATA_DIR"),
        }
        match self.prev_xdg.as_deref() {
            Some(v) => std::env::set_var("XDG_DATA_HOME", v),
            None => std::env::remove_var("XDG_DATA_HOME"),
        }
    }
}

// ---------------------------------------------------------------------------
// Sync tests — spec parsing
// ---------------------------------------------------------------------------

#[test]
fn parse_spec_accepts_shorthand_and_name() {
    let lua = lua_with_pm();
    let ok: bool = lua
        .load(
            r#"
            local pm = require("nefor-pm")
            local s = pm._internals.parse_spec({
              "amenocturne/nefor",
              name = "nefor-libs",
              commit = "1111111111111111111111111111111111111111",
              path = "lua-libs/",
            }, 1)
            return s.name == "nefor-libs"
              and s.url == "https://github.com/amenocturne/nefor.git"
              and s.ref == "1111111111111111111111111111111111111111"
              and s.ref_kind == "commit"
              and s.path == "lua-libs/"
            "#,
        )
        .eval()
        .expect("eval");
    assert!(ok, "shorthand parse should produce normalized spec");
}

#[test]
fn parse_spec_requires_exact_config_identity_regardless_of_engine_version() {
    let lua = lua_with_pm();
    lua.load(
        r#"
      local pm = require("nefor-pm")
      for _, version in ipairs({"0.1.9", "0.1.9-nightly"}) do
        nefor.version = version
        for _, fields in ipairs({{}, {tag="v0.1.9"}, {branch="main"}, {commit="abc"}}) do
          fields[1], fields.name = "owner/repo", "x"
          local ok, err = pcall(pm._internals.parse_spec, fields, 1)
          assert(not ok and tostring(err):find("exact full"))
        end
      end
      local raw = {name="local", dir="relative"}
      pm._internals.parse_spec(raw, 1)
      assert(raw.dir == "relative", "parsing must not mutate caller spec")
    "#,
    )
    .exec()
    .expect("missing immutable identity rejected");
}

#[test]
fn engine_ref_returns_tag_for_exact_semver() {
    let lua = lua_with_pm();
    lua.load(r#"nefor.version = "1.2.3""#)
        .exec()
        .expect("set version");
    let (ref_val, kind): (String, String) = lua
        .load(
            r#"
            local pm = require("nefor-pm")
            return pm.engine_ref()
            "#,
        )
        .eval()
        .expect("eval");
    assert_eq!(ref_val, "v1.2.3");
    assert_eq!(kind, "tag");
}

#[test]
fn engine_ref_returns_main_when_no_version() {
    let lua = lua_with_pm();
    let (ref_val, kind): (String, String) = lua
        .load(
            r#"
            local pm = require("nefor-pm")
            return pm.engine_ref()
            "#,
        )
        .eval()
        .expect("eval");
    assert_eq!(ref_val, "main");
    assert_eq!(kind, "branch");
}

#[test]
fn parse_spec_rejects_missing_name() {
    let lua = lua_with_pm();
    let err = lua
        .load(
            r#"
            local pm = require("nefor-pm")
            pm._internals.parse_spec({ "owner/repo" }, 3)
            "#,
        )
        .exec()
        .expect_err("missing name must fail");
    let msg = err.to_string();
    assert!(
        msg.contains("spec #3 missing required `name` field"),
        "got: {msg}"
    );
    assert!(msg.contains("non-empty string"), "got: {msg}");
}

#[test]
fn parse_spec_rejects_empty_string_name() {
    let lua = lua_with_pm();
    let err = lua
        .load(
            r#"
            local pm = require("nefor-pm")
            pm._internals.parse_spec({ "owner/repo", name = "" }, 2)
            "#,
        )
        .exec()
        .expect_err("empty name must fail");
    assert!(err.to_string().contains("non-empty string"), "got: {err}");
}

#[test]
fn parse_spec_rejects_conflicting_tag_and_commit() {
    let lua = lua_with_pm();
    let err = lua
        .load(
            r#"
            local pm = require("nefor-pm")
            pm._internals.parse_spec({
              "o/r", name = "x", tag = "v1", commit = "deadbeef",
            }, 1)
            "#,
        )
        .exec()
        .expect_err("tag+commit must fail");
    assert!(err.to_string().contains("exact full"));
}

#[test]
fn parse_spec_rejects_no_source() {
    let lua = lua_with_pm();
    let err = lua
        .load(
            r#"
            local pm = require("nefor-pm")
            pm._internals.parse_spec({ name = "x" }, 1)
            "#,
        )
        .exec()
        .expect_err("missing source must fail");
    assert!(err.to_string().contains("exact full"));
}

#[test]
fn parse_spec_dev_override_skips_source_requirement() {
    let lua = lua_with_pm();
    let ok: bool = lua
        .load(
            r#"
            local pm = require("nefor-pm")
            local s = pm._internals.parse_spec({
              name = "x", dir = "/tmp/x",
            }, 1)
            return s.dir == "/tmp/x"
            "#,
        )
        .eval()
        .expect("eval");
    assert!(ok);
}

#[test]
fn parse_spec_rejects_url_and_shorthand_together() {
    let lua = lua_with_pm();
    let err = lua
        .load(
            r#"
            local pm = require("nefor-pm")
            pm._internals.parse_spec({
              "o/r", name = "x", url = "https://example.com/r.git",
            }, 1)
            "#,
        )
        .exec()
        .expect_err("shorthand+url must fail");
    assert!(err.to_string().contains("shorthand"));
}

// ---------------------------------------------------------------------------
// Sync tests — lockfile round-trip
// ---------------------------------------------------------------------------

#[test]
fn lockfile_roundtrip_sorted_keys() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _g = DataDirGuard::new(tempdir.path());

    let lua = lua_with_pm();
    lua.load(
        r#"
        pm = require("nefor-pm")
        pm._internals.write_lockfile({
          zeta  = { ref = "v1", commit = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", build_hash = nil },
          alpha = { ref = "v2", commit = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", build_hash = "h2" },
          mid   = { ref = "v3", commit = "cccccccccccccccccccccccccccccccccccccccc" },
        })
        "#,
    )
    .exec()
    .expect("write");

    let body = std::fs::read_to_string(tempdir.path().join("plugins").join("nefor-pm.lock.json"))
        .expect("read lockfile");
    // Keys must be sorted alphabetically: alpha, mid, zeta.
    let alpha_pos = body.find("\"alpha\"").expect("alpha present");
    let mid_pos = body.find("\"mid\"").expect("mid present");
    let zeta_pos = body.find("\"zeta\"").expect("zeta present");
    assert!(
        alpha_pos < mid_pos && mid_pos < zeta_pos,
        "keys must be sorted; got {body}"
    );

    let ok: bool = lua
        .load(
            r#"
            local lock = pm._internals.read_lockfile()
            return lock.alpha.commit == "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
              and lock.mid.commit == "cccccccccccccccccccccccccccccccccccccccc"
              and lock.zeta.ref == "v1"
            "#,
        )
        .eval()
        .expect("read");
    assert!(ok);
}

#[test]
fn lockfile_read_missing_returns_empty() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _g = DataDirGuard::new(tempdir.path());

    let lua = lua_with_pm();
    let n: i64 = lua
        .load(
            r#"
            local pm = require("nefor-pm")
            local lock = pm._internals.read_lockfile()
            local count = 0
            for _ in pairs(lock) do count = count + 1 end
            return count
            "#,
        )
        .eval()
        .expect("eval");
    assert_eq!(n, 0);
}

// ---------------------------------------------------------------------------
#[test]
fn immutable_registration_loads_without_mutating_data_root() {
    let source = tempfile::tempdir().expect("source");
    let data = tempfile::tempdir().expect("data");
    let _g = DataDirGuard::new(data.path());
    let plug_dir = source.path().join("immutable-lib");
    std::fs::create_dir_all(plug_dir.join("sub")).expect("mkdir");
    std::fs::write(plug_dir.join("init.lua"), "return { value = 'root' }\n").expect("root");
    std::fs::write(plug_dir.join("sub/init.lua"), "return { value = 'sub' }\n").expect("sub");

    let lua = lua_with_pm();
    let values: (String, String) = lua
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            pm.register({{ {{ name = "immutable-lib", dir = "{}" }} }})
            return pm.load("immutable-lib").value, pm.load("immutable-lib.sub").value
            "#,
            plug_dir.display()
        ))
        .eval()
        .expect("registered modules load");
    assert_eq!(values, ("root".into(), "sub".into()));
    assert!(
        !data.path().join("plugins").exists(),
        "read-only registration must not create pm state"
    );
}

#[test]
fn root_resolves_registered_consumer_neutral_package() {
    let source = tempfile::tempdir().expect("source");
    let data = tempfile::tempdir().expect("data");
    let _g = DataDirGuard::new(data.path());
    std::fs::create_dir_all(source.path().join("lib")).expect("package lib");

    let lua = lua_with_pm();
    let root: String = lua
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            pm.register({{ {{ name = "nefor-mag", dir = "{}" }} }})
            return pm.root("nefor-mag")
            "#,
            source.path().display()
        ))
        .eval()
        .expect("registered package root");
    assert_eq!(root, source.path().display().to_string());
    assert!(!data.path().join("plugins").exists());
}

#[test]
fn root_resolves_dir_override_and_existing_managed_package() {
    let data = tempfile::tempdir().expect("data");
    let source = tempfile::tempdir().expect("source");
    let _g = DataDirGuard::new(data.path());
    std::fs::create_dir_all(source.path().join("book")).expect("source package");

    let lua = lua_with_pm();
    let override_root: String = lua
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            pm.install({{ {{ name = "custom-mag", dir = "{}" }} }})
            return pm.root("custom-mag")
            "#,
            source.path().display()
        ))
        .eval()
        .expect("dir override root");
    assert_eq!(override_root, source.path().display().to_string());

    let materialized = data.path().join("plugins").join("existing-data");
    std::fs::create_dir_all(materialized.join("lib")).expect("managed data package");
    let later_process = lua_with_pm();
    let existing_root: String = later_process
        .load(r#"return require("nefor-pm").root("existing-data")"#)
        .eval()
        .expect("existing managed root");
    assert_eq!(existing_root, materialized.display().to_string());
}

#[test]
fn immutable_registration_accepts_namespace_without_root_module() {
    let source = tempfile::tempdir().expect("source");
    let data = tempfile::tempdir().expect("data");
    let _g = DataDirGuard::new(data.path());
    let namespace = source.path().join("libs");
    std::fs::create_dir_all(namespace.join("child")).expect("mkdir");
    std::fs::write(
        namespace.join("child/init.lua"),
        "return { value = 'child' }\n",
    )
    .expect("child module");

    let lua = lua_with_pm();
    let value: String = lua
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            pm.register({{ {{ name = "libs", dir = "{}" }} }})
            return pm.load("libs.child").value
            "#,
            namespace.display()
        ))
        .eval()
        .expect("registered namespace loads children");
    assert_eq!(value, "child");
}

#[test]
fn immutable_registration_rejects_rebinding() {
    let first = tempfile::tempdir().expect("first");
    let second = tempfile::tempdir().expect("second");
    let data = tempfile::tempdir().expect("data");
    let _g = DataDirGuard::new(data.path());
    for dir in [first.path(), second.path()] {
        std::fs::write(dir.join("init.lua"), "return {}\n").expect("module");
    }
    let lua = lua_with_pm();
    let err = lua
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            pm.register({{ {{ name = "fixed", dir = "{}" }} }})
            pm.register({{ {{ name = "fixed", dir = "{}" }} }})
            "#,
            first.path().display(),
            second.path().display()
        ))
        .exec()
        .expect_err("rebind must fail");
    assert!(err.to_string().contains("different source"), "{err}");
}

// Sync tests — pm.load via dir override + pm.bin
// ---------------------------------------------------------------------------

#[test]
fn dir_override_install_makes_require_work() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _g = DataDirGuard::new(tempdir.path());
    let plug_dir = tempdir.path().join("my-plugin");
    std::fs::create_dir_all(&plug_dir).expect("mkdir");
    std::fs::write(
        plug_dir.join("init.lua"),
        "return { hello = function() return 'world' end }\n",
    )
    .expect("write module");

    let lua = lua_with_pm();
    let ok: bool = lua
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            pm.install({{ {{ name = "my-plugin", dir = "{}" }} }})
            local mod = pm.load("my-plugin")
            return mod.hello() == "world"
            "#,
            plug_dir.display()
        ))
        .eval()
        .expect("eval");
    assert!(ok);

    // The install must have placed a symlink at <plugins_root>/<name>
    // pointing at the dev dir.
    let link = tempdir.path().join("plugins").join("my-plugin");
    let target = std::fs::read_link(&link).expect("read_link");
    assert_eq!(target, plug_dir, "symlink target");
}

#[test]
fn dir_override_basename_can_differ_from_name() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let data = tempfile::tempdir().expect("data");
    let _g = DataDirGuard::new(data.path());
    // dir basename = "lua", name = "nefor-tui". Pre-fix this combination
    // was rejected at parse time; post-fix it resolves via the symlink.
    let plug_dir = tempdir.path().join("repo/plugins/nefor-tui/lua");
    std::fs::create_dir_all(&plug_dir).expect("mkdir");
    std::fs::write(plug_dir.join("init.lua"), "return { tag = 'nefor-tui' }\n").expect("write");

    let lua = lua_with_pm();
    let tag: String = lua
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            pm.install({{ {{ name = "nefor-tui", dir = "{}" }} }})
            return pm.load("nefor-tui").tag
            "#,
            plug_dir.display()
        ))
        .eval()
        .expect("eval");
    assert_eq!(tag, "nefor-tui");
}

#[test]
fn dir_override_replaces_existing_symlink_when_dir_changes() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _g = DataDirGuard::new(tempdir.path());
    let first_dir = tempdir.path().join("first");
    let second_dir = tempdir.path().join("second");
    std::fs::create_dir_all(&first_dir).expect("mkdir first");
    std::fs::create_dir_all(&second_dir).expect("mkdir second");
    std::fs::write(first_dir.join("init.lua"), "return { which = 'first' }\n").expect("w1");
    std::fs::write(second_dir.join("init.lua"), "return { which = 'second' }\n").expect("w2");

    let lua = lua_with_pm();
    let _: bool = lua
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            pm.install({{ {{ name = "swap", dir = "{}" }} }})
            return true
            "#,
            first_dir.display()
        ))
        .eval()
        .expect("install 1");

    let link = tempdir.path().join("plugins").join("swap");
    assert_eq!(std::fs::read_link(&link).expect("link 1"), first_dir);

    // Re-run with a different dir: symlink must repoint.
    let lua2 = lua_with_pm();
    let which: String = lua2
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            pm.install({{ {{ name = "swap", dir = "{}" }} }})
            return pm.load("swap").which
            "#,
            second_dir.display()
        ))
        .eval()
        .expect("install 2");
    assert_eq!(which, "second");
    assert_eq!(std::fs::read_link(&link).expect("link 2"), second_dir);
}

#[test]
fn dir_override_install_is_idempotent() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _g = DataDirGuard::new(tempdir.path());
    let plug_dir = tempdir.path().join("p");
    std::fs::create_dir_all(&plug_dir).expect("mkdir");
    std::fs::write(plug_dir.join("init.lua"), "return { ok = true }\n").expect("w");

    let lua = lua_with_pm();
    let _: bool = lua
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            pm.install({{ {{ name = "p", dir = "{}" }} }})
            return true
            "#,
            plug_dir.display()
        ))
        .eval()
        .expect("install 1");

    let link = tempdir.path().join("plugins").join("p");
    let mtime_before = std::fs::symlink_metadata(&link)
        .expect("stat 1")
        .modified()
        .expect("mtime 1");
    std::thread::sleep(std::time::Duration::from_millis(50));

    let lua2 = lua_with_pm();
    let _: bool = lua2
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            pm.install({{ {{ name = "p", dir = "{}" }} }})
            return true
            "#,
            plug_dir.display()
        ))
        .eval()
        .expect("install 2");

    let mtime_after = std::fs::symlink_metadata(&link)
        .expect("stat 2")
        .modified()
        .expect("mtime 2");
    assert_eq!(mtime_before, mtime_after, "symlink must not be recreated");
}

#[test]
fn dir_override_refuses_to_clobber_non_symlink_entry() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _g = DataDirGuard::new(tempdir.path());
    let plug_dir = tempdir.path().join("real");
    std::fs::create_dir_all(&plug_dir).expect("mkdir plug");
    std::fs::write(plug_dir.join("init.lua"), "return {}\n").expect("w");

    // Simulate a leftover from a prior clone-based install: a real
    // directory at <plugins_root>/<name>.
    let leftover = tempdir.path().join("plugins").join("real");
    std::fs::create_dir_all(&leftover).expect("mkdir leftover");

    let lua = lua_with_pm();
    let err = lua
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            pm.install({{ {{ name = "real", dir = "{}" }} }})
            "#,
            plug_dir.display()
        ))
        .exec()
        .expect_err("non-symlink leftover must error");
    assert!(
        err.to_string().contains("non-symlink entry already exists"),
        "got: {err}"
    );
}

#[test]
fn bin_resolves_default_and_named_binary() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let plug_dir = tempdir.path().join("openai-provider");
    let bin_dir = plug_dir.join("bin");
    std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
    let bin_a = bin_dir.join("openai-provider");
    let bin_b = bin_dir.join("openai-provider-helper");
    std::fs::write(&bin_a, b"fake").expect("write bin a");
    std::fs::write(&bin_b, b"fake").expect("write bin b");

    let lua = lua_with_pm();
    let (default, named): (String, String) = lua
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            pm._internals.register("openai-provider", "{}")
            return pm.bin("openai-provider"),
                   pm.bin("openai-provider", "openai-provider-helper")
            "#,
            plug_dir.display()
        ))
        .eval()
        .expect("eval");
    assert_eq!(default, bin_a.display().to_string());
    assert_eq!(named, bin_b.display().to_string());
}

#[test]
fn bin_missing_raises() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let plug_dir = tempdir.path().join("noplug");
    std::fs::create_dir_all(plug_dir.join("bin")).expect("mkdir");

    let lua = lua_with_pm();
    let err = lua
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            pm._internals.register("noplug", "{}")
            pm.bin("noplug")
            "#,
            plug_dir.display()
        ))
        .exec()
        .expect_err("missing bin must fail");
    let msg = err.to_string();
    assert!(msg.contains("not found"), "expected 'not found' in: {msg}");
}

// ---------------------------------------------------------------------------
// Sync tests — build_hash determinism
// ---------------------------------------------------------------------------

#[test]
fn build_hash_changes_with_tag_but_not_dir() {
    let lua = lua_with_pm();
    let (h1, h2, h3): (String, String, String) = lua
        .load(
            r#"
            local pm = require("nefor-pm")
            -- Build function included so compute_build_hash actually runs.
            local b = function() end
            local h1 = pm._internals.compute_build_hash({
              name = "x", tag = "v1", build = b,
            })
            local h2 = pm._internals.compute_build_hash({
              name = "x", tag = "v1", build = b, dir = "/different",
            })
            local h3 = pm._internals.compute_build_hash({
              name = "x", tag = "v2", build = b,
            })
            return h1, h2, h3
            "#,
        )
        .eval()
        .expect("eval");
    assert_eq!(h1, h2, "dir must not affect build_hash");
    assert_ne!(h1, h3, "tag change must invalidate build_hash");
}

#[test]
fn build_hash_nil_when_no_build_function() {
    let lua = lua_with_pm();
    let v: Value = lua
        .load(
            r#"
            local pm = require("nefor-pm")
            return pm._internals.compute_build_hash({ name = "x", tag = "v1" })
            "#,
        )
        .eval()
        .expect("eval");
    assert!(matches!(v, Value::Nil), "no build = no build_hash");
}

// ---------------------------------------------------------------------------
// Async install tests — drive against a local file:// git repo.
// ---------------------------------------------------------------------------

/// Create a self-contained git repo under `path` with a single commit on the
/// `main` branch. Returns the file:// URL safe to pass to `git clone`.
fn make_origin_repo(path: &std::path::Path) -> String {
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(path)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    std::fs::create_dir_all(path).expect("mkdir origin");
    git(&["init", "--initial-branch=main", "--quiet"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Test"]);
    // Layout: lua-libs/ has a Lua module; rust-bin/ has unrelated content,
    // so sparse-checkout can prove it extracts only the requested subtree.
    std::fs::create_dir_all(path.join("lua-libs")).expect("mkdir lua-libs");
    std::fs::write(
        path.join("lua-libs").join("test-lib.lua"),
        "return { value = 42 }\n",
    )
    .expect("write test-lib.lua");
    std::fs::create_dir_all(path.join("rust-bin")).expect("mkdir rust-bin");
    std::fs::write(path.join("rust-bin").join("README"), "decoy\n").expect("write decoy");
    std::fs::write(path.join("README.md"), "root\n").expect("write root README");
    git(&["add", "."]);
    git(&["commit", "-m", "init", "--quiet"]);

    format!("file://{}", path.display())
}

fn git_head(path: &std::path::Path) -> String {
    let out = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(path)
        .output()
        .expect("head");
    assert!(out.status.success());
    String::from_utf8(out.stdout)
        .expect("utf8")
        .trim()
        .to_owned()
}

fn run_git(path: &std::path::Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(path)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn run_git_isolated(path: &std::path::Path, args: &[&str], global_config: &std::path::Path) {
    let home = global_config.parent().expect("isolated Git home");
    let out = Command::new("git")
        .args(args)
        .current_dir(path)
        .env("GIT_CONFIG_GLOBAL", global_config)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .output()
        .expect("run isolated git");
    assert!(
        out.status.success(),
        "isolated git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn install_clones_and_creates_lockfile() {
    let work = tempfile::tempdir().expect("workdir");
    let origin = work.path().join("origin");
    let url = make_origin_repo(&origin);
    let pin = git_head(&origin);

    let data = tempfile::tempdir().expect("datadir");
    let _g = DataDirGuard::new(data.path());

    let lua = lua_with_pm();
    let script = format!(
        r#"
        local pm = require("nefor-pm")
        pm.install({{
          {{ name = "test-plugin", url = "{}", commit = "{pin}" }},
        }})
        return true
        "#,
        url
    );
    let ok: bool = lua.load(&script).eval().expect("install");
    assert!(ok);

    // The clone should exist with README.md present.
    let cloned = data
        .path()
        .join("plugins")
        .join("test-plugin")
        .join("README.md");
    assert!(cloned.exists(), "clone missing: {}", cloned.display());

    // Lockfile must contain the entry with a commit sha.
    let lockfile = data.path().join("plugins").join("nefor-pm.lock.json");
    let body = std::fs::read_to_string(&lockfile).expect("read lockfile");
    assert!(
        body.contains("\"test-plugin\""),
        "lock missing entry: {body}"
    );
    assert!(body.contains(&pin), "ref not recorded: {body}");
}

#[test]
fn install_reconciles_config_upgrade_downgrade_and_update_refreshes_same_pin() {
    let work = tempfile::tempdir().expect("workdir");
    let origin = work.path().join("origin");
    let url = make_origin_repo(&origin);
    let first = git_head(&origin);
    std::fs::write(origin.join("README.md"), "new head\n").expect("write");
    run_git(&origin, &["add", "."]);
    run_git(&origin, &["commit", "-m", "new head", "--quiet"]);
    let second = git_head(&origin);
    let data = tempfile::tempdir().expect("data");
    let _g = DataDirGuard::new(data.path());
    let lua = lua_with_pm();
    lua.globals().set("url", url).expect("url");
    lua.globals().set("first", first).expect("first");
    lua.globals().set("second", second).expect("second");
    lua.load(r#"
      local pm = require("nefor-pm")
      local fs = nefor.fs
      fs.mkdir_p(fs.data_root() .. "/plugins")
      fs.write_file(pm._internals.lockfile_path(), nefor.json.encode({tool={ref="main",commit=first}}))
      local spec = {name="tool",url=url,commit=second}
      local builds = 0
      spec.build = function(p) builds = builds + 1; fs.write_file(p.dir .. "/bin/tool", p.ref) end
      spec.verify = function(p)
        assert(assert(fs.read(p.dir .. "/bin/tool")) == p.identity.commit)
        return {commit=p.identity.commit}
      end
      local r = pm.install({spec}).tool
      assert(r.identity.commit == second and r.verification.commit == second and builds == 1)
      spec.commit = first
      pm.install({spec})
      assert(pm._internals.read_lockfile().tool.commit == first and builds == 2)
      pm.install({spec})
      assert(builds == 2)
      pm.update({spec})
      assert(builds == 3 and pm._internals.read_lockfile().tool.commit == first)
      local lock = assert(fs.read(pm._internals.lockfile_path()))
      spec.commit = second
      spec.build = function() error("failed build") end
      assert(not pcall(pm.install, {spec}))
      assert(assert(fs.read(pm.bin("tool"))) == first)
      assert(assert(fs.read(pm._internals.lockfile_path())) == lock)
      spec.build = function(p) fs.write_file(p.dir .. "/bin/tool", p.ref) end
      spec.verify = function() error("wrong binary") end
      assert(not pcall(pm.install, {spec}))
      assert(assert(fs.read(pm.bin("tool"))) == first)
      spec.verify = nil
      local write = fs.write_file
      fs.write_file = function(path, value)
        if path == pm._internals.lockfile_path() .. ".tmp" then return {ok=false,error="lock denied"} end
        return write(path,value)
      end
      assert(not pcall(pm.install, {spec}))
      assert(assert(fs.read(pm.bin("tool"))) == first)
      assert(assert(fs.read(pm._internals.lockfile_path())) == lock)
      fs.write_file = write
    "#).exec().expect("config reconciliation and transactional failures");
}

#[test]
fn install_uses_valid_pin_offline_and_rejects_invalid_pin() {
    let work = tempfile::tempdir().expect("workdir");
    let origin = work.path().join("origin");
    let url = make_origin_repo(&origin);
    let pin = git_head(&origin);
    let data = tempfile::tempdir().expect("datadir");
    let _g = DataDirGuard::new(data.path());
    let lua = lua_with_pm();
    let install = format!(
        r#"local pm = require("nefor-pm"); pm.install({{{{ name = "offline", url = "{}", commit = "{pin}" }}}})"#,
        url
    );
    lua.load(&install).exec().expect("initial install");

    std::fs::remove_dir_all(&origin).expect("remove origin to simulate offline");
    lua.load(&install)
        .exec()
        .expect("exact local pin must not fetch while offline");

    let checkout = data.path().join("plugins").join("offline");
    run_git(&checkout, &["checkout", "--detach", "HEAD~0"]);
    std::fs::write(checkout.join("README.md"), "dirty but same commit\n").expect("dirty checkout");
    run_git(&checkout, &["add", "README.md"]);
    run_git(&checkout, &["config", "user.email", "test@example.com"]);
    run_git(&checkout, &["config", "user.name", "Test"]);
    run_git(
        &checkout,
        &["commit", "-m", "wrong local commit", "--quiet"],
    );
    let err = lua
        .load(&install)
        .exec()
        .expect_err("wrong local commit with no origin must fail loudly");
    assert!(err.to_string().contains("nefor-pm[offline]"), "{err}");
}

#[test]
fn sync_checkout_adopts_exact_declared_commit() {
    let work = tempfile::tempdir().expect("workdir");
    let origin = work.path().join("origin");
    let url = make_origin_repo(&origin);
    run_git(&origin, &["tag", "v1.0.0"]);
    let first = git_head(&origin);

    std::fs::write(origin.join("README.md"), "tag-two\n").expect("update README");
    run_git(&origin, &["add", "README.md"]);
    run_git(&origin, &["commit", "-m", "tag two", "--quiet"]);
    run_git(&origin, &["tag", "v1.0.1"]);
    let second = git_head(&origin);

    let data = tempfile::tempdir().expect("datadir");
    let _g = DataDirGuard::new(data.path());
    let checkout = data.path().join("managed-upstream");

    let lua = lua_with_pm();
    let (first_ref, second_ref, first_body, second_body): (String, String, String, String) = lua
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            local function read_readme(dir)
              local f = assert(io.open(dir .. "/README.md", "r"))
              local body = f:read("*a")
              f:close()
              return body
            end
            local dir = "{}"
            local first = pm.sync_checkout({{
              name = "managed-upstream",
              dir = dir,
              url = "{}",
              ref = "{first}",
              ref_kind = "commit",
            }})
            local first_body = read_readme(dir)
            local second = pm.sync_checkout({{
              name = "managed-upstream",
              dir = dir,
              url = "{}",
              ref = "{second}",
              ref_kind = "commit",
            }})
            local second_body = read_readme(dir)
            return first.ref, second.ref, first_body, second_body
            "#,
            checkout.display(),
            url,
            url
        ))
        .eval()
        .expect("sync checkout");

    assert_eq!(first_ref, first);
    assert_eq!(second_ref, second);
    assert_eq!(first_body, "root\n");
    assert_eq!(second_body, "tag-two\n");
}

#[test]
fn sync_checkout_reconciles_local_commits_and_reuses_matching_identity_offline() {
    let work = tempfile::tempdir().expect("workdir");
    let source = work.path().join("source");
    let _url = make_origin_repo(&source);
    let first = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&source)
        .output()
        .expect("read first commit");
    assert!(first.status.success());
    let first = String::from_utf8_lossy(&first.stdout).trim().to_owned();

    std::fs::write(source.join("README.md"), "local-only second commit\n").expect("update");
    run_git(&source, &["add", "README.md"]);
    run_git(&source, &["commit", "-m", "local only", "--quiet"]);
    let second = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&source)
        .output()
        .expect("read second commit");
    assert!(second.status.success());
    let second = String::from_utf8_lossy(&second.stdout).trim().to_owned();

    let data = tempfile::tempdir().expect("datadir");
    let _g = DataDirGuard::new(data.path());
    let checkout = data.path().join("managed-nefor");
    let lockfile = data.path().join("nefor.commit");
    let lua = lua_with_pm();
    let sync = |commit: &str, update: bool| {
        let operation = if update {
            "update_checkout"
        } else {
            "sync_checkout"
        };
        lua.load(format!(
            r#"
            local pm = require("nefor-pm")
            local resolved = pm.{operation}({{
              name = "managed-nefor",
              dir = "{}",
              url = "{}",
              ref = "{commit}",
              ref_kind = "commit",
              lockfile = "{}",
            }})
            return resolved.dir, resolved.commit, resolved.head
            "#,
            checkout.display(),
            source.display(),
            lockfile.display(),
        ))
        .eval::<(String, String, String)>()
    };

    let (resolved_dir, commit, head) = sync(&first, false).expect("resolve local commit");
    assert_eq!(resolved_dir, checkout.to_string_lossy());
    assert_eq!(commit, first);
    assert_eq!(
        head, first,
        "reported identity must be verified checkout HEAD"
    );

    let (_, commit, _) = sync(&second, false).expect("ordinary sync keeps pin");
    assert_eq!(commit, second, "ordinary sync must adopt desired commit");

    std::fs::remove_dir_all(&checkout).expect("remove managed checkout");
    let (_, commit, head) =
        sync(&second, false).expect("fresh checkout reproduces authoritative pin");
    assert_eq!(commit, second);
    assert_eq!(head, second);

    std::fs::rename(&source, work.path().join("source-offline")).expect("hide source");
    let (_, commit, head) = sync(&second, false).expect("reuse exact checkout offline");
    assert_eq!(commit, second);
    assert_eq!(head, second);

    std::fs::rename(work.path().join("source-offline"), &source).expect("restore source");
    let (_, commit, head) = sync(&second, true).expect("explicit update moves pin");
    assert_eq!(commit, second);
    assert_eq!(head, second);
    assert_eq!(
        std::fs::read_to_string(lockfile).expect("read lock").trim(),
        second
    );
}

#[test]
fn git_identity_includes_repository_and_subtree_and_checkout_lock_failures_roll_back() {
    let work = tempfile::tempdir().expect("work");
    let origin = work.path().join("origin");
    let url = make_origin_repo(&origin);
    let first = git_head(&origin);
    let data = tempfile::tempdir().expect("data");
    let _g = DataDirGuard::new(data.path());
    let lua = lua_with_pm();
    lua.globals().set("url", url).expect("url");
    lua.globals().set("first", first).expect("first");
    lua.load(r#"
      local pm = require("nefor-pm")
      local fs = nefor.fs
      local spec = {name="parts",url=url,commit=first,path="lua-libs"}
      pm.install({spec})
      local root = pm.root("parts")
      assert(fs.exists(root .. "/test-lib.lua") and not fs.exists(root .. "/rust-bin"))
      spec.path = "rust-bin"
      pm.install({spec})
      assert(assert(fs.read(root .. "/README")) == "decoy\n" and not fs.exists(root .. "/test-lib.lua"))
      local lock = assert(fs.read(pm._internals.lockfile_path()))
      spec.path = "absent"
      assert(not pcall(pm.install, {spec}))
      assert(assert(fs.read(root .. "/README")) == "decoy\n")
      spec.path, spec.url = "rust-bin", url .. "-offline"
      local ok, err = pcall(pm.install, {spec})
      assert(not ok and tostring(err):find(spec.url, 1, true))
      assert(assert(fs.read(pm._internals.lockfile_path())) == lock)
      local checkout = {name="source",dir=fs.data_root() .. "/checkout",url=url,ref=first,ref_kind="commit",lockfile=fs.data_root() .. "/checkout.commit"}
      pm.sync_checkout(checkout)
      local old = assert(fs.read(checkout.lockfile))
      local write = fs.write_file
      fs.write_file = function(path, value)
        if path == checkout.lockfile .. ".tmp" then return {ok=false,error="lock denied"} end
        return write(path,value)
      end
      local ok, err = pcall(pm.update_checkout, checkout)
      assert(not ok and tostring(err):find("lock denied", 1, true))
      assert(assert(fs.read(checkout.lockfile)) == old)
      assert(assert(fs.read(checkout.dir .. "/README.md")) == "root\n")
      fs.write_file = write
      checkout.ref = "main"
      assert(not pcall(pm.sync_checkout, checkout), "symbolic revisions have no fallback")
      checkout.ref = first
      fs.write_file(checkout.lockfile, "bad lock")
      assert(not pcall(pm.sync_checkout, checkout))
    "#).exec().expect("repository/subtree authority and checkout rollback");
}

#[test]
fn install_sparse_checkout_pulls_only_subtree() {
    let work = tempfile::tempdir().expect("workdir");
    let origin = work.path().join("origin");
    let url = make_origin_repo(&origin);
    let pin = git_head(&origin);

    let data = tempfile::tempdir().expect("datadir");
    let _g = DataDirGuard::new(data.path());

    let lua = lua_with_pm();
    let script = format!(
        r#"
        local pm = require("nefor-pm")
        pm.install({{
          {{ name = "subtree-only", url = "{}", commit = "{pin}", path = "lua-libs/" }},
        }})
        return true
        "#,
        url
    );
    let ok: bool = lua.load(&script).eval().expect("install");
    assert!(ok);

    let plug_root = data.path().join("plugins").join("subtree-only");
    // Post-flatten: contents of `lua-libs/` live directly at <plug_root>/.
    // The subtree path component is removed so `package.path`'s
    // `<plugins_root>/?/init.lua` graft resolves correctly.
    let flat = plug_root.join("test-lib.lua");
    let nested = plug_root.join("lua-libs").join("test-lib.lua");
    let decoy = plug_root.join("rust-bin").join("README");
    let dotgit = plug_root.join(".git");
    assert!(
        flat.exists(),
        "flattened lua file missing: {}",
        flat.display()
    );
    assert!(
        !nested.exists(),
        "subtree path component not removed: {}",
        nested.display()
    );
    assert!(
        !decoy.exists(),
        "sparse-checkout leaked rust-bin/: {}",
        decoy.display()
    );
    assert!(
        dotgit.exists(),
        ".git was disturbed by flatten: {}",
        dotgit.display()
    );
}

/// Build a repo whose contents live deep in a path
/// (`subdir/deep/lib/init.lua`). Mirrors how real plugins ship inside the
/// nefor monorepo (e.g. `plugins/openai-provider/lua/openai-provider/`).
fn make_deep_origin_repo(path: &std::path::Path) -> String {
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(path)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    std::fs::create_dir_all(path).expect("mkdir origin");
    git(&["init", "--initial-branch=main", "--quiet"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Test"]);
    let deep = path.join("subdir").join("deep").join("lib");
    std::fs::create_dir_all(&deep).expect("mkdir deep");
    std::fs::write(deep.join("init.lua"), "return { name = 'deep-lib' }\n")
        .expect("write init.lua");
    std::fs::write(deep.join("helper.lua"), "return { tag = 'helper' }\n")
        .expect("write helper.lua");
    std::fs::write(path.join("README.md"), "root\n").expect("write README");
    git(&["add", "."]);
    git(&["commit", "-m", "init", "--quiet"]);
    format!("file://{}", path.display())
}

#[test]
fn install_flattens_deeply_nested_sparse_subtree() {
    let work = tempfile::tempdir().expect("workdir");
    let origin = work.path().join("origin");
    let url = make_deep_origin_repo(&origin);
    let pin = git_head(&origin);

    let data = tempfile::tempdir().expect("datadir");
    let _g = DataDirGuard::new(data.path());

    let lua = lua_with_pm();
    let script = format!(
        r#"
        local pm = require("nefor-pm")
        pm.install({{
          {{ name = "deep-lib", url = "{}", commit = "{pin}",
             path = "subdir/deep/lib/" }},
        }})
        local mod = pm.load("deep-lib")
        return mod.name
        "#,
        url
    );
    let name: String = lua.load(&script).eval().expect("install");
    assert_eq!(
        name, "deep-lib",
        "require('deep-lib') must resolve to init.lua flattened up from the subtree"
    );

    let plug_root = data.path().join("plugins").join("deep-lib");
    // Files are flat: <plug_root>/init.lua, <plug_root>/helper.lua.
    assert!(
        plug_root.join("init.lua").exists(),
        "init.lua not at flat path: {}",
        plug_root.join("init.lua").display()
    );
    assert!(
        plug_root.join("helper.lua").exists(),
        "helper.lua not at flat path"
    );
    // Intermediate path components are gone.
    assert!(
        !plug_root.join("subdir").exists(),
        "intermediate subdir/ should be removed"
    );
    // .git survives so subsequent updates work.
    assert!(
        plug_root.join(".git").exists(),
        ".git was disturbed by flatten"
    );
    // Re-running install is idempotent: the flat layout stays in place.
    let ok: bool = lua
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            pm.install({{
              {{ name = "deep-lib", url = "{}", commit = "{pin}",
                 path = "subdir/deep/lib/" }},
            }})
            return pm.load("deep-lib").name == "deep-lib"
            "#,
            url
        ))
        .eval()
        .expect("re-install");
    assert!(ok, "idempotent re-install must keep deep-lib loadable");
}

#[test]
fn install_runs_build_callback_and_records_hash() {
    let work = tempfile::tempdir().expect("workdir");
    let origin = work.path().join("origin");
    let url = make_origin_repo(&origin);
    let pin = git_head(&origin);

    let data = tempfile::tempdir().expect("datadir");
    let _g = DataDirGuard::new(data.path());

    let lua = lua_with_pm();
    // Outer raw string uses `r##"..."##` so the embedded `"#!/bin/sh` doesn't
    // close it prematurely (`r#"..."#` would).
    let script = format!(
        r##"
        local pm = require("nefor-pm")
        local invocations = 0
        local function build(plugin)
          invocations = invocations + 1
          -- Pretend to compile by writing a fake binary into plugin.dir/bin/<name>.
          local f = io.open(plugin.dir .. "/bin/" .. plugin.name, "w")
          if not f then error("open bin failed") end
          f:write("#!/bin/sh\necho built\n")
          f:close()
          _G._last_plugin_dir = plugin.dir
          _G._last_plugin_tag = plugin.tag
        end
        pm.install({{
          {{ name = "with-build", url = "{}", commit = "{pin}", build = build }},
        }})
        _G._first_invocation_count = invocations
        local first_bin = pm.bin("with-build")
        -- Run install again — build_hash unchanged, fresh clone present →
        -- build must NOT re-run.
        pm.install({{
          {{ name = "with-build", url = "{}", commit = "{pin}", build = build }},
        }})
        _G._second_invocation_count = invocations
        return first_bin
        "##,
        url, url
    );
    let bin_path: String = lua.load(&script).eval().expect("install");

    assert!(
        std::path::Path::new(&bin_path).exists(),
        "build artefact missing: {bin_path}"
    );
    let first: i64 = lua
        .globals()
        .get("_first_invocation_count")
        .expect("first count");
    let second: i64 = lua
        .globals()
        .get("_second_invocation_count")
        .expect("second count");
    assert_eq!(first, 1, "build must run on first install");
    assert_eq!(
        second, 1,
        "build must be skipped on second idempotent install"
    );
    let last_dir: String = lua.globals().get("_last_plugin_dir").expect("plugin.dir");
    assert!(last_dir.ends_with("/content"), "plugin.dir = {last_dir}");
    let last_tag: String = lua.globals().get("_last_plugin_tag").expect("plugin.tag");
    assert_eq!(last_tag, pin);
}

#[test]
fn install_reports_download_before_clone_and_never_reports_ready_after_clone_failure() {
    let data = tempfile::tempdir().expect("datadir");
    let _g = DataDirGuard::new(data.path());
    let lua = lua_with_pm();

    let (message, events): (String, String) = lua
        .load(
            r#"
            local pm = require("nefor-pm")
            local events = {}
            local real_run = nefor.engine.exec
            nefor.engine.exec = function(argv, opts)
              if argv[1] == "git" and argv[2] == "clone" then
                assert(events[1] == "blocked: Downloading package")
                return { code = 19, stdout = "", stderr = "fixture clone blocked" }, "git exited 19: fixture clone blocked"
              end
              if argv[1] == "mktemp" then return real_run(argv, opts) end
              error("unexpected process: " .. tostring(argv[1]))
            end
            local ok, err = pcall(function()
              pm.install({
                { name = "blocked", url = "https://invalid.example/plugin.git", commit = "1111111111111111111111111111111111111111" },
              }, {
                on_progress = function(name, phase)
                  events[#events + 1] = name .. ": " .. phase
                end,
              })
            end)
            assert(not ok)
            return tostring(err), table.concat(events, "|")
            "#,
        )
        .eval()
        .expect("exercise failed clone");

    assert!(message.contains("fixture clone blocked"), "{message}");
    assert_eq!(events, "blocked: Downloading package");
}

#[test]
fn install_reports_cold_phases_and_ready_only_after_lock_is_saved() {
    let work = tempfile::tempdir().expect("workdir");
    let origin = work.path().join("origin");
    let url = make_origin_repo(&origin);
    let pin = git_head(&origin);
    let data = tempfile::tempdir().expect("datadir");
    let _g = DataDirGuard::new(data.path());
    let lua = lua_with_pm();

    let (cold, cached): (String, String) = lua
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            local events = {{}}
            local function build(_) end
            local opts = {{
              on_progress = function(name, phase)
                if phase == "Ready" then
                  assert(nefor.fs.exists(nefor.fs.data_root() .. "/plugins/nefor-pm.lock.json"))
                end
                events[#events + 1] = name .. ": " .. phase
              end,
            }}
            local specs = {{
              {{ name = "phased", url = "{}", commit = "{pin}", build = build }},
            }}
            pm.install(specs, opts)
            local cold = table.concat(events, "|")
            events = {{}}
            pm.install(specs, opts)
            return cold, table.concat(events, "|")
            "#,
            url
        ))
        .eval()
        .expect("install twice");

    assert_eq!(
        cold,
        format!("phased: Downloading package|phased: Fetching revision {pin}|phased: Checking out {pin}|phased: Building package|phased: Ready")
    );
    assert_eq!(cached, "", "a fully cached install must not report work");
}

#[test]
fn install_does_not_report_ready_when_build_fails() {
    let work = tempfile::tempdir().expect("workdir");
    let origin = work.path().join("origin");
    let url = make_origin_repo(&origin);
    let pin = git_head(&origin);
    let data = tempfile::tempdir().expect("datadir");
    let _g = DataDirGuard::new(data.path());
    let lua = lua_with_pm();

    let (message, events): (String, String) = lua
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            local events = {{}}
            local ok, err = pcall(function()
              pm.install({{
                {{
                  name = "broken-build",
                  url = "{}",
                  commit = "{pin}",
                  build = function() error("fixture compiler failure") end,
                }},
              }}, {{
                on_progress = function(name, phase)
                  events[#events + 1] = name .. ": " .. phase
                end,
              }})
            end)
            assert(not ok)
            return tostring(err), table.concat(events, "|")
            "#,
            url
        ))
        .eval()
        .expect("exercise failed build");

    assert!(message.contains("fixture compiler failure"), "{message}");
    assert_eq!(
        events,
        format!("broken-build: Downloading package|broken-build: Fetching revision {pin}|broken-build: Checking out {pin}|broken-build: Building package")
    );
}

#[test]
fn stderr_progress_writes_and_flushes_one_line_without_touching_stdout() {
    let lua = lua_with_pm();
    let (line, flushes, stdout_writes): (String, i64, i64) = lua
        .load(
            r#"
            local pm = require("nefor-pm")
            local stderr = { text = "", flushes = 0 }
            function stderr:write(value) self.text = self.text .. value end
            function stderr:flush() self.flushes = self.flushes + 1 end
            local stdout = { writes = 0 }
            function stdout:write(_) self.writes = self.writes + 1 end
            io.stderr = stderr
            io.stdout = stdout
            pm.stderr_progress("fixture", "Compiling classifier (Cargo)")
            return stderr.text, stderr.flushes, stdout.writes
            "#,
        )
        .eval()
        .expect("report progress");

    assert_eq!(line, "[nefor-pm] fixture: Compiling classifier (Cargo)\n");
    assert_eq!(flushes, 1);
    assert_eq!(stdout_writes, 0);
}

#[test]
fn managed_da_package_materializes_lfs_builds_and_resolves_private_binary() {
    let work = tempfile::tempdir().expect("workdir");
    let origin = work.path().join("origin");
    let url = make_origin_repo(&origin);
    std::fs::create_dir_all(origin.join("classifier")).expect("classifier dir");
    std::fs::write(
        origin.join("classifier/model.onnx"),
        "version https://git-lfs.github.com/spec/v1\noid sha256:test\nsize 1048576\n",
    )
    .expect("model pointer");
    run_git(&origin, &["add", "."]);
    run_git(&origin, &["commit", "-m", "add model pointer", "--quiet"]);
    let commit = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&origin)
        .output()
        .expect("rev-parse fixture")
        .stdout;
    let commit = String::from_utf8(commit)
        .expect("utf8 commit")
        .trim()
        .to_owned();

    let data = tempfile::tempdir().expect("datadir");
    let _g = DataDirGuard::new(data.path());
    let lua = lua_with_pm();
    let script = format!(
        r#"
        local pm = require("nefor-pm")
        local da = require("libs.tool-validator.da")
        local real_run = nefor.engine.exec
        local lfs_calls, cargo_calls = 0, 0
        local events = {{}}
        nefor.engine.exec = function(argv, opts)
          if argv[1] == "git" and argv[2] == "lfs" then
            assert(events[#events] == "fixture-da: Downloading classifier model (Git LFS)")
            lfs_calls = lfs_calls + 1
            if argv[3] == "install" then
              assert(argv[4] == "--local")
              assert(argv[5] == "--skip-repo")
            elseif argv[3] == "pull" then
              assert(argv[4] == "--include")
              assert(argv[5] == "classifier/model.onnx")
              assert(argv[6] == "--exclude")
              assert(argv[7] == "")
              local f = assert(io.open(opts.cwd .. "/classifier/model.onnx", "wb"))
              f:write(string.rep("m", 1024 * 1024))
              f:close()
            else
              error("unexpected Git LFS command")
            end
            return {{ code = 0, stdout = "", stderr = "" }}
          end
          if argv[1] == "cargo" then
            assert(events[#events] == "fixture-da: Compiling classifier (Cargo)")
            cargo_calls = cargo_calls + 1
            local root
            for i, arg in ipairs(argv) do
              if arg == "--root" then root = argv[i + 1] end
            end
            if root == "." then root = opts.cwd end
            local f = assert(io.open(root .. "/bin/da", "wb"))
            f:write("fixture da")
            f:close()
            return {{ code = 0, stdout = "", stderr = "" }}
          end
          return real_run(argv, opts)
        end
        pm.install({{ da.package {{ name = "fixture-da", url = "{}", commit = "{}" }} }}, {{
          on_progress = function(name, phase)
            events[#events + 1] = name .. ": " .. phase
          end,
        }})
        return pm.bin("fixture-da", "da"), lfs_calls, cargo_calls, table.concat(events, "|")
        "#,
        url, commit
    );
    let (binary, lfs_calls, cargo_calls, events): (String, i64, i64, String) =
        lua.load(script).eval().expect("install managed da fixture");
    assert_eq!(
        binary,
        data.path()
            .join("plugins/fixture-da/bin/da")
            .to_string_lossy()
    );
    assert_eq!(
        lfs_calls, 2,
        "local LFS filters must be prepared before materialization"
    );
    assert_eq!(cargo_calls, 1, "private package build must run once");
    assert_eq!(
        events,
        concat!(
            "fixture-da: Downloading package|",
            "fixture-da: Fetching revision ",
            "{}|",
            "fixture-da: Checking out ",
            "{}|",
            "fixture-da: Building package|",
            "fixture-da: Downloading classifier model (Git LFS)|",
            "fixture-da: Compiling classifier (Cargo)|",
            "fixture-da: Ready"
        )
        .replace("{}", &commit)
    );
}

#[test]
fn managed_da_package_reports_missing_git_lfs_prerequisite() {
    let fixture = tempfile::tempdir().expect("fixture");
    std::fs::create_dir_all(fixture.path().join("classifier")).expect("classifier dir");
    std::fs::write(
        fixture.path().join("classifier/model.onnx"),
        "version https://git-lfs.github.com/spec/v1\noid sha256:test\nsize 1048576\n",
    )
    .expect("model pointer");

    let lua = lua_with_pm();
    lua.globals()
        .set("fixture_root", fixture.path().to_string_lossy().as_ref())
        .expect("fixture root");
    let error = lua
        .load(
            r#"
            local da = require("libs.tool-validator.da")
            nefor.engine.exec = function(_)
              return nil, "spawn failed: git-lfs unavailable"
            end
            da._internals.build { dir = fixture_root, name = "da" }
            "#,
        )
        .exec()
        .expect_err("missing Git LFS must fail");
    let message = error.to_string();
    assert!(message.contains("install Git LFS"), "{message}");
    assert!(message.contains("git-lfs unavailable"), "{message}");
}

#[test]
fn managed_da_package_preserves_success_output_when_pointer_remains() {
    let fixture = tempfile::tempdir().expect("fixture");
    std::fs::create_dir_all(fixture.path().join("classifier")).expect("classifier dir");
    std::fs::write(
        fixture.path().join("classifier/model.onnx"),
        "version https://git-lfs.github.com/spec/v1\noid sha256:test\nsize 1048576\n",
    )
    .expect("model pointer");

    let lua = lua_with_pm();
    lua.globals()
        .set("fixture_root", fixture.path().to_string_lossy().as_ref())
        .expect("fixture root");
    let error = lua
        .load(
            r#"
            local da = require("libs.tool-validator.da")
            nefor.engine.exec = function(argv)
              if argv[3] == "install" then
                return { code = 0, stdout = "install-out", stderr = "install-err" }
              end
              return { code = 0, stdout = "pull-out", stderr = "pull-err" }
            end
            da._internals.build { dir = fixture_root, name = "da" }
            "#,
        )
        .exec()
        .expect_err("unchanged pointer must fail");
    let message = error.to_string();
    assert!(message.contains("Git LFS did not materialize"), "{message}");
    for expected in ["install-out", "install-err", "pull-out", "pull-err"] {
        assert!(
            message.contains(expected),
            "missing {expected:?}: {message}"
        );
    }
}

#[test]
fn managed_da_package_initializes_lfs_and_overrides_fetch_exclusion() {
    let fixture = tempfile::tempdir().expect("fixture");
    let source = fixture.path().join("source");
    let checkout = fixture.path().join("checkout");
    let global_config = fixture.path().join("isolated-global.gitconfig");
    std::fs::write(&global_config, "").expect("empty global git config");

    std::fs::create_dir_all(source.join("classifier")).expect("classifier dir");
    run_git_isolated(
        &source,
        &["init", "--initial-branch=main", "--quiet"],
        &global_config,
    );
    run_git_isolated(
        &source,
        &["config", "user.email", "test@example.com"],
        &global_config,
    );
    run_git_isolated(&source, &["config", "user.name", "Test"], &global_config);
    run_git_isolated(
        &source,
        &["lfs", "install", "--local", "--skip-repo"],
        &global_config,
    );
    run_git_isolated(
        &source,
        &["lfs", "track", "classifier/*.onnx"],
        &global_config,
    );
    let model = b"small local classifier fixture\n";
    std::fs::write(source.join("classifier/model.onnx"), model).expect("model content");
    run_git_isolated(
        &source,
        &["add", ".gitattributes", "classifier/model.onnx"],
        &global_config,
    );
    run_git_isolated(
        &source,
        &["commit", "-m", "add LFS fixture", "--quiet"],
        &global_config,
    );

    let clone = Command::new("git")
        .args([
            "clone",
            &format!("file://{}", source.display()),
            checkout.to_string_lossy().as_ref(),
        ])
        .env("GIT_CONFIG_GLOBAL", &global_config)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .env("HOME", fixture.path())
        .env("XDG_CONFIG_HOME", fixture.path().join("xdg"))
        .output()
        .expect("clone LFS fixture");
    assert!(
        clone.status.success(),
        "clone failed: {}",
        String::from_utf8_lossy(&clone.stderr)
    );
    run_git_isolated(
        &checkout,
        &["config", "lfs.fetchexclude", "classifier/model.onnx"],
        &global_config,
    );
    assert!(
        std::fs::read_to_string(checkout.join("classifier/model.onnx"))
            .expect("pointer before build")
            .starts_with("version https://git-lfs.github.com/spec/v1")
    );

    let lua = lua_with_pm();
    lua.globals()
        .set("fixture_root", checkout.to_string_lossy().as_ref())
        .expect("fixture root");
    lua.globals()
        .set(
            "fixture_global_config",
            global_config.to_string_lossy().as_ref(),
        )
        .expect("global config");
    lua.globals()
        .set("fixture_home", fixture.path().to_string_lossy().as_ref())
        .expect("fixture home");
    lua.globals()
        .set(
            "fixture_xdg_config_home",
            fixture.path().join("xdg").to_string_lossy().as_ref(),
        )
        .expect("fixture XDG config home");
    lua.load(
        r#"
        local da = require("libs.tool-validator.da")
        local real_run = nefor.engine.exec
        nefor.engine.exec = function(argv, opts)
          if argv[1] == "git" then
            opts = opts or {}
            opts.env = {
              GIT_CONFIG_GLOBAL = fixture_global_config,
              GIT_CONFIG_NOSYSTEM = "1",
              HOME = fixture_home,
              XDG_CONFIG_HOME = fixture_xdg_config_home,
            }
            local result, err = real_run(argv, opts)
            if argv[3] == "install" then
              local hook = io.open(opts.cwd .. "/.git/hooks/pre-push", "rb")
              assert(hook == nil, "repository-local filter setup installed a hook")
            end
            return result, err
          elseif argv[1] == "cargo" then
            return { code = 0, stdout = "", stderr = "" }
          end
          return real_run(argv, opts)
        end
        da._internals.build { dir = fixture_root, name = "da" }
        "#,
    )
    .exec()
    .expect("materialize real local LFS fixture");

    assert_eq!(
        std::fs::read(checkout.join("classifier/model.onnx")).expect("materialized model"),
        model
    );
    let process_filter = Command::new("git")
        .args(["config", "--local", "--get", "filter.lfs.process"])
        .current_dir(&checkout)
        .env("GIT_CONFIG_GLOBAL", &global_config)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", fixture.path())
        .env("XDG_CONFIG_HOME", fixture.path().join("xdg"))
        .output()
        .expect("read local LFS filter");
    assert!(process_filter.status.success());
    assert_eq!(
        String::from_utf8_lossy(&process_filter.stdout).trim(),
        "git-lfs filter-process"
    );

    let pointer = Command::new("git")
        .args(["show", "HEAD:classifier/model.onnx"])
        .current_dir(&checkout)
        .env("GIT_CONFIG_GLOBAL", &global_config)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", fixture.path())
        .env("XDG_CONFIG_HOME", fixture.path().join("xdg"))
        .output()
        .expect("read committed pointer");
    assert!(pointer.status.success());
    let mut dirty_pointer = pointer.stdout;
    dirty_pointer.extend_from_slice(b"# local modification\n");
    std::fs::write(checkout.join("classifier/model.onnx"), &dirty_pointer)
        .expect("write modified pointer");

    let dirty_lua = lua_with_pm();
    dirty_lua
        .globals()
        .set("fixture_root", checkout.to_string_lossy().as_ref())
        .expect("fixture root");
    dirty_lua
        .globals()
        .set(
            "fixture_global_config",
            global_config.to_string_lossy().as_ref(),
        )
        .expect("global config");
    dirty_lua
        .globals()
        .set("fixture_home", fixture.path().to_string_lossy().as_ref())
        .expect("fixture home");
    dirty_lua
        .globals()
        .set(
            "fixture_xdg_config_home",
            fixture.path().join("xdg").to_string_lossy().as_ref(),
        )
        .expect("fixture XDG config home");
    let dirty_error = dirty_lua
        .load(
            r#"
            local da = require("libs.tool-validator.da")
            local real_run = nefor.engine.exec
            nefor.engine.exec = function(argv, opts)
              if argv[1] == "git" then
                opts = opts or {}
                opts.env = {
                  GIT_CONFIG_GLOBAL = fixture_global_config,
                  GIT_CONFIG_NOSYSTEM = "1",
                  HOME = fixture_home,
                  XDG_CONFIG_HOME = fixture_xdg_config_home,
                }
                return real_run(argv, opts)
              end
              error("dirty pointer reached compiler")
            end
            da._internals.build { dir = fixture_root, name = "da" }
            "#,
        )
        .exec()
        .expect_err("Git LFS must not overwrite a modified pointer");
    assert!(
        dirty_error
            .to_string()
            .contains("Git LFS did not materialize"),
        "{dirty_error}"
    );
    assert_eq!(
        std::fs::read(checkout.join("classifier/model.onnx")).expect("dirty pointer remains"),
        dirty_pointer,
        "the helper must not force-overwrite a modified model"
    );
    assert_eq!(
        std::fs::read(&global_config).expect("read isolated global config"),
        b"",
        "Git LFS setup must not mutate global configuration"
    );
}

#[test]
fn install_skips_clone_when_lockfile_matches_head() {
    let work = tempfile::tempdir().expect("workdir");
    let origin = work.path().join("origin");
    let url = make_origin_repo(&origin);
    let pin = git_head(&origin);

    let data = tempfile::tempdir().expect("datadir");
    let _g = DataDirGuard::new(data.path());

    let lua = lua_with_pm();
    let install_script = format!(
        r#"
        local pm = require("nefor-pm")
        pm.install({{
          {{ name = "twice", url = "{}", commit = "{pin}" }},
        }})
        return true
        "#,
        url
    );
    let _: bool = lua.load(&install_script).eval().expect("install 1");

    let plug_dir = data.path().join("plugins").join("twice");
    let head_path = plug_dir.join(".git").join("HEAD");
    let mtime_before = std::fs::metadata(&head_path)
        .expect("stat head")
        .modified()
        .expect("mtime");

    // Sleep a beat so a second clone would produce a distinguishable mtime.
    std::thread::sleep(std::time::Duration::from_millis(50));

    let _: bool = lua.load(&install_script).eval().expect("install 2");
    let mtime_after = std::fs::metadata(&head_path)
        .expect("stat head 2")
        .modified()
        .expect("mtime");
    assert_eq!(
        mtime_before, mtime_after,
        ".git/HEAD mtime must not change on idempotent re-install"
    );
}

#[test]
fn install_invalid_lockfile_fails_loudly() {
    let data = tempfile::tempdir().expect("datadir");
    let _g = DataDirGuard::new(data.path());
    let plugins = data.path().join("plugins");
    std::fs::create_dir_all(&plugins).expect("plugins dir");
    let lua = lua_with_pm();
    for body in ["not json\n", "", r#"{"bad":{"ref":"main","commit":"abc"}}"#] {
        std::fs::write(plugins.join("nefor-pm.lock.json"), body).expect("lock");
        let err = lua
            .load(r#"local pm = require("nefor-pm"); pm.install({})"#)
            .exec()
            .expect_err("invalid lock must fail");
        assert!(err.to_string().contains("lockfile"), "{err}");
    }
}

#[test]
fn install_failed_clone_surfaces_structured_error() {
    let data = tempfile::tempdir().expect("datadir");
    let _g = DataDirGuard::new(data.path());

    let lua = lua_with_pm();
    // file:// URL pointing at a path with no repo — `git clone` exits
    // non-zero. pm wraps the data in a clean `nefor-pm[<name>]: ...` error.
    let bogus = data.path().join("definitely-not-a-repo");
    let url = format!("file://{}", bogus.display());
    let err = lua
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            pm.install({{
              {{ name = "broken", url = "{}", commit = "1111111111111111111111111111111111111111" }},
            }})
            "#,
            url
        ))
        .exec()
        .expect_err("clone of missing repo must error");
    let msg = err.to_string();
    assert!(
        msg.contains("nefor-pm[broken]"),
        "error must be labelled by name: {msg}"
    );
    assert!(
        msg.contains("git exited"),
        "error must surface the structured exit: {msg}"
    );
}

// ---------------------------------------------------------------------------
// pm.load — dotted requires resolve through Lua's normal package.path search
// once pm.install has grafted the plugin's parent dir.
// ---------------------------------------------------------------------------

#[test]
fn load_resolves_submodule_under_plugin_dir() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let _g = DataDirGuard::new(tempdir.path());
    let plug_dir = tempdir.path().join("nefor-libs");
    std::fs::create_dir_all(&plug_dir).expect("mkdir plugin root");
    std::fs::write(plug_dir.join("subm.lua"), "return { tag = 'subm' }\n").expect("write subm");
    std::fs::write(plug_dir.join("init.lua"), "return { tag = 'root' }\n")
        .expect("write root init");

    let lua = lua_with_pm();
    let (a, b): (String, String) = lua
        .load(format!(
            r#"
            local pm = require("nefor-pm")
            pm.install({{ {{ name = "nefor-libs", dir = "{}" }} }})
            local root = pm.load("nefor-libs")
            local sub  = pm.load("nefor-libs.subm")
            return root.tag, sub.tag
            "#,
            plug_dir.display()
        ))
        .eval()
        .expect("eval");
    assert_eq!(a, "root");
    assert_eq!(b, "subm");
}

// Transaction tests isolate HTTP while retaining real checksum/extraction/filesystem behavior.
fn lua_with_archive_pm() -> Lua {
    let lua = lua_with_pm();
    lua.load(r#"
      -- The download path widens cqueues' header line limit around lua-http.
      package.preload["cqueues.socket"] = function()
        local maxline = 4096
        return { setmaxline = function(value)
          local previous = maxline
          if value then maxline = value end
          return previous
        end }
      end
      package.preload["http.request"] = function()
        return { new_from_uri = function(url)
          return { go = function()
            local input = io.open(assert(url:match("^file://(.*)$")), "rb")
            local connection = { close = function() if input then input:close(); input = nil end end }
            local headers = { get = function(_, key) if key == ":status" then return input and "200" or "404" end end }
            return headers, { state = "closed", shutdown = connection.close, save_body_to_file = function(_, output)
              while true do
                local chunk = input:read(4096)
                if not chunk then break end
                assert(output:write(chunk))
              end
              return true
            end }
          end }
        end }
      end
    "#).exec().expect("HTTP archive fixture");
    lua
}

// Local release fixtures exercise the download/extract/replace boundary without a network.
fn archive_fixture(root: &std::path::Path, name: &str) -> (String, String) {
    archive_fixture_content(root, name, name)
}

fn archive_fixture_content(root: &std::path::Path, name: &str, body: &str) -> (String, String) {
    let package = root.join(name);
    std::fs::create_dir_all(package.join("bin")).expect("fixture bin");
    std::fs::write(package.join("bin/tool"), body).expect("fixture executable");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(
        package.join("bin/tool"),
        std::fs::Permissions::from_mode(0o755),
    )
    .expect("executable");
    let archive = root.join(format!("{name}.tar.gz"));
    assert!(Command::new("tar")
        .args(["-czf"])
        .arg(&archive)
        .arg("-C")
        .arg(root)
        .arg(name)
        .status()
        .expect("tar")
        .success());
    let hash = Command::new("shasum")
        .args(["-a", "256"])
        .arg(&archive)
        .output()
        .expect("shasum");
    assert!(hash.status.success());
    let digest = String::from_utf8(hash.stdout)
        .expect("checksum text")
        .split_whitespace()
        .next()
        .expect("digest")
        .to_owned();
    (format!("file://{}", archive.display()), digest)
}

fn archive_spec(url: &str, sha256: &str) -> String {
    format!(
        r#"{{ name = "tool", archive = {{ url = "{url}", sha256 = "{sha256}", strip_components = 1 }} }}"#
    )
}

#[test]
fn archives_install_cache_and_upgrade_exact_pins_without_build_tools() {
    let work = tempfile::tempdir().expect("workdir");
    let data = tempfile::tempdir().expect("datadir");
    let _g = DataDirGuard::new(data.path());
    let lua = lua_with_archive_pm();
    let (url, digest) = archive_fixture(work.path(), "first");
    lua.load(format!(r#"
        pm = require("nefor-pm")
        events = {{}}
        opts = {{ on_progress = function(_, phase) events[#events + 1] = phase end }}
        spec = {}
        local run = nefor.engine.exec
        nefor.engine.exec = function(argv, opts)
          assert(argv[1] ~= "cargo" and argv[1] ~= "git" and argv[1] ~= "curl", "binary installation needs no source tools or curl")
          return run(argv, opts)
        end
        pm.install({{spec}}, opts)
        assert(events[#events] == "Ready")
        assert(assert(nefor.fs.read(pm.bin("tool"))) == "first")
        events = {{}}
        nefor.engine.exec = function() error("cached install started a process") end
        pm.install({{spec}}, opts)
        assert(#events == 0)
        nefor.engine.exec = run
    "#, archive_spec(&url, &digest))).exec().expect("install and cache archive");
    let (url, digest) = archive_fixture(work.path(), "second");
    lua.load(format!(
        r#"
        pm.install({{{}}}, opts)
        assert(assert(nefor.fs.read(pm.bin("tool"))) == "second", "install adopts declaration")
        pm.update({{{}}}, opts)
        assert(assert(nefor.fs.read(pm.bin("tool"))) == "second")
        assert(pm._internals.read_lockfile().tool.sha256 == "{}")
    "#,
        archive_spec(&url, &digest),
        archive_spec(&url, &digest),
        digest
    ))
    .exec()
    .expect("upgrade explicit archive pin");
}

#[test]
fn archive_verification_reports_actual_binary_and_rejects_cached_mismatch_offline() {
    let work = tempfile::tempdir().expect("work");
    let data = tempfile::tempdir().expect("data");
    let _g = DataDirGuard::new(data.path());
    let lua = lua_with_archive_pm();
    let (old_url, old_sha) =
        archive_fixture_content(work.path(), "older", "#!/bin/sh\necho da 0.2.0\n");
    let (new_url, new_sha) =
        archive_fixture_content(work.path(), "newer", "#!/bin/sh\necho da 0.3.0\n");
    lua.load(format!(r##"
      local pm = require("nefor-pm")
      local da = require("libs.tool-validator.da")
      local fs = nefor.fs
      local older, newer = {}, {}
      older.verify = function(p) return da.verify_version(p.dir .. "/bin/tool", "0.2.0") end
      newer.verify = function(p) return da.verify_version(p.dir .. "/bin/tool", "0.3.0") end
      local result = pm.install({{older}}).tool
      assert(result.verification.version == "0.2.0" and result.verification.executable == pm.bin("tool"))
      result = pm.install({{newer}}).tool
      assert(result.verification.version == "0.3.0" and result.identity.sha256 == newer.archive.sha256)
      result = pm.install({{older}}).tool
      assert(result.verification.version == "0.2.0", "explicit downgrade adopts desired version")
      local http = require("http.request")
      local fetch = http.new_from_uri
      http.new_from_uri = function() error("offline download denied") end
      assert(pm.install({{older}}).tool.verification.version == "0.2.0")
      local lock = assert(fs.read(pm._internals.lockfile_path()))
      local binary = assert(fs.read(pm.bin("tool")))
      local ok, err = pcall(pm.install, {{newer}})
      assert(not ok and tostring(err):find("desired", 1, true) and tostring(err):find(newer.archive.sha256, 1, true))
      assert(assert(fs.read(pm._internals.lockfile_path())) == lock)
      assert(assert(fs.read(pm.bin("tool"))) == binary)
      fs.write_file(pm.bin("tool"), "#!/bin/sh\necho da 0.9.0\n")
      assert(not pcall(pm.install, {{older}}), "marker cannot hide wrong cached binary")
      fs.write_file(pm.bin("tool"), "#!/bin/sh\nexit 0\n")
      assert(not pcall(pm.install, {{older}}), "empty version output is not success")
      http.new_from_uri = fetch
      local bad = {}
      bad.verify = older.verify
      assert(not pcall(pm.install, {{bad}}), "staged wrong version fails")
      assert(assert(fs.read(pm._internals.lockfile_path())) == lock)
      assert(assert(fs.read(pm.bin("tool"))) == "#!/bin/sh\nexit 0\n")
      fs.write_file(pm.bin("tool"), binary)
      local refreshed = pm.update({{older}}).tool
      assert(refreshed.verification.version == "0.2.0")
      pm.register({{{{name="readonly", dir=refreshed.dir}}}})
      older.name = "readonly"
      assert(not pcall(pm.install, {{older}}), "registered roots cannot be rebound")
    "##, archive_spec(&old_url, &old_sha), archive_spec(&new_url, &new_sha), archive_spec(&new_url, &new_sha)))
        .exec().expect("real executable verification across archive lifecycle");
}

#[test]
fn archive_failures_preserve_previous_installation_and_lock() {
    let work = tempfile::tempdir().expect("workdir");
    let data = tempfile::tempdir().expect("datadir");
    let _g = DataDirGuard::new(data.path());
    let lua = lua_with_archive_pm();
    let (url, digest) = archive_fixture(work.path(), "original");
    lua.load(format!(
        r#"pm = require("nefor-pm"); pm.install({{{}}})"#,
        archive_spec(&url, &digest)
    ))
    .exec()
    .expect("first install");
    let lock_path = data.path().join("plugins/nefor-pm.lock.json");
    let lock = std::fs::read(&lock_path).expect("original lock");
    let missing = format!("file://{}/missing.tar.gz", work.path().display());
    let (new_url, new_digest) = archive_fixture(work.path(), "replacement");
    let scenarios = [
        (archive_spec(&url, &"0".repeat(64)), "", "SHA-256 mismatch"),
        (
            archive_spec(&missing, &digest),
            "",
            "HTTP request returned status 404",
        ),
        (
            archive_spec(&new_url, &new_digest),
            r#"
          local http = require("http.request")
          local new_request = http.new_from_uri
          http.new_from_uri = function(url)
            local request = new_request(url)
            local go = request.go
            request.go = function()
              local headers, stream = go()
              stream.save_body_to_file = function(_, file)
                assert(file:write("partial archive"))
                return nil, "truncated download"
              end
              return headers, stream
            end
            return request
          end
        "#,
            "truncated download",
        ),
        (
            archive_spec(&new_url, &new_digest),
            r#"
          local real = nefor.engine.exec
          nefor.engine.exec = function(argv, opts)
            if argv[1] == "tar" then return { code = 2, stdout = "", stderr = "bad archive" }, "tar exited 2: bad archive" end
            return real(argv, opts)
          end
        "#,
            "tar exited",
        ),
        (
            archive_spec(&new_url, &new_digest),
            r#"
          local real = nefor.fs.write_file
          nefor.fs.write_file = function(path, body)
            if path:match("nefor%-pm.lock.json.tmp$") then return { ok = false, error = "disk full" } end
            return real(path, body)
          end
        "#,
            "cannot write lockfile",
        ),
    ];
    for (spec, inject, expected) in scenarios {
        let attempt = lua_with_archive_pm();
        attempt
            .load(format!(
                r#"
            local pm = require("nefor-pm")
            {inject}
            local events = {{}}
            local ok, err = pcall(pm.install, {{{spec}}}, {{
              on_progress = function(_, phase) events[#events + 1] = phase end,
            }})
            assert(not ok and tostring(err):find("{expected}", 1, true), tostring(err))
            for _, phase in ipairs(events) do assert(phase ~= "Ready") end
            assert(assert(nefor.fs.read(pm.bin("tool"))) == "original")
        "#
            ))
            .exec()
            .expect("failure preserves prior package");
        assert_eq!(std::fs::read(&lock_path).expect("retained lock"), lock);
        for entry in std::fs::read_dir(data.path().join("plugins")).expect("plugins") {
            let entry = entry.expect("plugin directory entry");
            if entry.file_type().expect("entry type").is_dir() {
                assert_eq!(
                    entry.file_name(),
                    "tool",
                    "failed attempts leave no staging directories"
                );
            }
        }
    }
}

#[test]
fn archive_cleanup_failure_does_not_misreport_a_committed_install() {
    let work = tempfile::tempdir().expect("workdir");
    let data = tempfile::tempdir().expect("datadir");
    let _g = DataDirGuard::new(data.path());
    let (url, digest) = archive_fixture(work.path(), "release");
    lua_with_archive_pm()
        .load(format!(
            r#"
      local pm = require("nefor-pm")
      local remove = nefor.fs.remove_dir_all
      nefor.fs.remove_dir_all = function(path)
        if path:find("/.tool.", 1, true) then return {{ ok = false, error = "cleanup fixture" }} end
        return remove(path)
      end
      local ready = false
      pm.install({{{}}}, {{ on_progress = function(_, phase) ready = phase == "Ready" end }})
      assert(ready)
      assert(assert(nefor.fs.read(pm.bin("tool"))) == "release")
      assert(pm._internals.read_lockfile().tool.sha256 == "{}")
    "#,
            archive_spec(&url, &digest),
            digest
        ))
        .exec()
        .expect("committed install succeeds despite cleanup warning");
}

#[test]
fn archives_replace_managed_git_but_refuse_unowned_directories_and_dev_links() {
    let work = tempfile::tempdir().expect("workdir");
    let data = tempfile::tempdir().expect("datadir");
    let _g = DataDirGuard::new(data.path());
    let origin = work.path().join("origin");
    let git_url = make_origin_repo(&origin);
    let pin = git_head(&origin);
    let (url, digest) = archive_fixture(work.path(), "release");
    let lua = lua_with_archive_pm();
    lua.load(format!(
        r#"
        local pm = require("nefor-pm")
        pm.install({{{{ name = "tool", url = "{git_url}", commit = "{pin}" }}}})
        pm.install({{{}}})
        assert(assert(nefor.fs.read(pm.bin("tool"))) == "release")
        assert(not nefor.fs.exists(pm.root("tool") .. "/.git"))
    "#,
        archive_spec(&url, &digest)
    ))
    .exec()
    .expect("Git to archive migration");
    let target = data.path().join("plugins/tool");
    std::fs::remove_file(data.path().join("plugins/nefor-pm.lock.json")).expect("remove ownership");
    let attempt = format!(
        r#"require("nefor-pm").install({{{}}})"#,
        archive_spec(&url, &digest)
    );
    let err = lua_with_archive_pm()
        .load(&attempt)
        .exec()
        .expect_err("unowned directory refused");
    assert!(err.to_string().contains("unowned directory"), "{err}");
    std::fs::remove_dir_all(&target).expect("remove fixture package");
    std::os::unix::fs::symlink(&origin, &target).expect("dev link");
    let err = lua_with_archive_pm()
        .load(&attempt)
        .exec()
        .expect_err("dev symlink refused");
    assert!(err.to_string().contains("development symlink"), "{err}");
    assert!(origin.join(".git").is_dir());
}

#[test]
fn archive_specs_and_da_release_platforms_are_explicit() {
    let lua = lua_with_pm();
    lua.load(r#"
        local parse = require("nefor-pm")._internals.parse_spec
        for _, key in ipairs({ "dir", "url", "branch", "tag", "commit", "path", "build" }) do
          local spec = { name = "tool", archive = { url = "x", sha256 = string.rep("a", 64) } }
          spec[key] = "conflict"
          assert(not pcall(parse, spec, 1))
        end
        local da = require("libs.tool-validator.da")
        local target = da._internals.release_target
        assert(target("Darwin", "arm64") == "aarch64-apple-darwin")
        assert(target("Linux", "aarch64") == "aarch64-unknown-linux-gnu")
        assert(target("Linux", "x86_64") == "x86_64-unknown-linux-gnu")
        assert(not pcall(target, "Darwin", "x86_64"))
        nefor.engine.exec = function(argv)
          return { code = 0, stdout = argv[2] == "-s" and "Darwin" or "arm64" }
        end
        assert(not pcall(da.release_package, { version = "0.3.0", checksums = {} }))
        local spec = da.release_package {
          version = "0.3.0", checksums = { ["aarch64-apple-darwin"] = string.rep("a", 64) },
        }
        assert(spec.build == nil and spec.commit == nil)
        assert(spec.archive.url == "https://github.com/amenocturne/da/releases/download/v0.3.0/da-aarch64-apple-darwin.tar.gz")
        assert(spec.archive.strip_components == 1)
    "#).exec().expect("archive contract");
}

#[test]
fn archive_http_transport_closes_resources_on_failures() {
    let destination = tempfile::NamedTempFile::new().expect("download destination");
    let lua = lua_with_pm();
    lua.load(format!(r#"
      local transport = require("nefor-pm.download")
      assert(package.loaded["http.request"] == nil, "HTTP dependency must load lazily")
      local scenario = "success"
      local closes = 0
      package.preload["cqueues.socket"] = function()
        local maxline = 4096
        return {{ setmaxline = function(value)
          local previous = maxline
          if value then maxline = value end
          return previous
        end }}
      end
      package.preload["http.request"] = function()
        return {{ new_from_uri = function()
          return {{ go = function()
            if scenario == "connect" then return nil, "connection refused" end
            return {{ get = function(_, key) if key == ":status" then return scenario == "status" and "503" or "200" end end }}, {{
              state = scenario == "success" and "closed" or "open",
              connection = {{ take_socket = function()
                return {{ close = function() closes = closes + 1 end }}
              end }},
              shutdown = function() closes = closes + 1 end,
              save_body_to_file = function(_, file)
                assert(file:write("partial"))
                if scenario == "partial" then return nil, "unexpected EOF" end
                if scenario == "write" then error("disk write failed") end
                return true
              end,
            }}
          end }}
        end }}
      end
      local path = {path:?}
      transport.download("https://fixture.invalid/archive", path)
      assert(closes == 1)
      for _, item in ipairs({{ {{"connect", "connection refused"}}, {{"status", "status 503"}},
                              {{"partial", "unexpected EOF"}}, {{"write", "disk write failed"}} }}) do
        scenario = item[1]
        local before = closes
        local ok, err = pcall(transport.download, "https://fixture.invalid/archive", path)
        assert(not ok and tostring(err):find(item[2], 1, true), tostring(err))
        assert(closes == before + (scenario == "connect" and 0 or 1))
        -- Closing the output is observable by replacing it after every failed attempt.
        local file = assert(io.open(path, "wb")); assert(file:write("replacement")); assert(file:close())
      end
    "#, path = destination.path().to_string_lossy().as_ref())).exec().expect("HTTP resource cleanup");
}

// Each worker has its own POSIX lock owner; separate Lua VMs in one process
// would not exercise inter-process advisory locks.
struct PmWorker {
    child: Child,
    log: PathBuf,
}

impl PmWorker {
    fn start(root: &Path, data: &Path, script: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let log = root.join(format!(
            "worker-{}.log",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let output = std::fs::File::create(&log).expect("worker output");
        let child = Command::new(std::env::current_exe().expect("test executable"))
            .args(["--exact", "pm_reconciliation_process_worker", "--nocapture"])
            .env("NEFOR_PM_TEST_SCRIPT", script)
            .env("NEFOR_DATA_DIR", data)
            .stdout(output.try_clone().expect("clone worker output"))
            .stderr(output)
            .spawn()
            .expect("spawn PM worker");
        Self { child, log }
    }

    fn diagnostics(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn wait_for(&mut self, marker: &Path) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !marker.exists() {
            assert!(
                self.child.try_wait().expect("poll worker").is_none(),
                "worker exited before {}: {}",
                marker.display(),
                self.diagnostics()
            );
            assert!(
                Instant::now() < deadline,
                "worker did not reach {}: {}",
                marker.display(),
                self.diagnostics()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn finish(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = self.child.try_wait().expect("poll worker") {
                assert!(status.success(), "worker failed: {}", self.diagnostics());
                return;
            }
            assert!(
                Instant::now() < deadline,
                "worker did not exit: {}",
                self.diagnostics()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn terminate(&mut self) {
        self.child.kill().expect("terminate blocked worker");
        self.child.wait().expect("reap blocked worker");
    }
}

impl Drop for PmWorker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn pm_reconciliation_process_worker() {
    let Ok(script) = std::env::var("NEFOR_PM_TEST_SCRIPT") else {
        return;
    };
    let lua = lua_with_pm();
    lua.globals()
        .set(
            "test_barrier",
            lua.create_function(|_, (marker, release): (String, Option<String>)| {
                std::fs::write(&marker, b"reached").map_err(mlua::Error::external)?;
                if let Some(release) = release {
                    let deadline = Instant::now() + Duration::from_secs(20);
                    while !Path::new(&release).exists() {
                        if Instant::now() >= deadline {
                            return Err(mlua::Error::external(format!(
                                "barrier release missing: {release}"
                            )));
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                Ok(())
            })
            .expect("barrier callback"),
        )
        .expect("install barrier");
    lua.load(&script).exec().expect("PM worker operation");
}

fn concurrent_pm_fixture() -> tempfile::TempDir {
    let root = lua_dir().parent().expect("repo root").join("tmp");
    std::fs::create_dir_all(&root).expect("project scratch directory");
    tempfile::Builder::new()
        .prefix("pm-concurrency-")
        .tempdir_in(root)
        .expect("concurrency fixture")
}

fn lua_string(value: impl AsRef<str>) -> String {
    serde_json::to_string(value.as_ref()).expect("Lua string")
}

fn install_statement(url: &str, commit: &str, name: &str) -> String {
    format!(
        "pm.install({{{{name={},url={},commit={}}}}})",
        lua_string(name),
        lua_string(url),
        lua_string(commit)
    )
}

fn announce_lock_attempt(marker: &Path) -> String {
    format!(
        r#"
      local fcntl = require("posix.fcntl")
      local original, announced = fcntl.fcntl, false
      fcntl.fcntl = function(fd, operation, value)
        if operation == fcntl.F_SETLKW and not announced then
          announced = true
          test_barrier({}, nil)
        end
        return original(fd, operation, value)
      end
    "#,
        lua_string(marker.to_string_lossy())
    )
}

fn pause_lock_write(marker: &Path, release: &Path, fail: bool) -> String {
    format!(
        r#"
      local fs = nefor.fs
      local original, paused = fs.write_file, false
      fs.write_file = function(path, value)
        local result = original(path, value)
        if path:sub(-4) == ".tmp" and not paused then
          paused = true
          test_barrier({}, {})
          if {} then return {{ok=false,error="fixture lock write rejected"}} end
        end
        return result
      end
    "#,
        lua_string(marker.to_string_lossy()),
        lua_string(release.to_string_lossy()),
        fail
    )
}

fn package_lock(data: &Path) -> serde_json::Value {
    serde_json::from_slice(
        &std::fs::read(data.join("plugins/nefor-pm.lock.json")).expect("package lock"),
    )
    .expect("valid package lock")
}

#[test]
fn concurrent_cached_installs_share_one_consistent_package_and_lock() {
    let root = concurrent_pm_fixture();
    let data = root.path().join("data");
    let origin = root.path().join("origin");
    let url = make_origin_repo(&origin);
    let commit = git_head(&origin);
    let operation = install_statement(&url, &commit, "shared");
    let base = "local pm = require('nefor-pm')\n";
    PmWorker::start(root.path(), &data, &format!("{base}{operation}")).finish();
    let blocked = root.path().join("writer-paused");
    let attempted = root.path().join("waiter-attempted");
    let release = root.path().join("release-writer");
    let mut first = PmWorker::start(
        root.path(),
        &data,
        &format!(
            "{base}{}{operation}",
            pause_lock_write(&blocked, &release, false)
        ),
    );
    first.wait_for(&blocked);
    let mut second = PmWorker::start(
        root.path(),
        &data,
        &format!("{base}{}{operation}", announce_lock_attempt(&attempted)),
    );
    second.wait_for(&attempted);
    std::fs::write(&release, b"continue").expect("release writer");
    first.finish();
    second.finish();
    assert_eq!(package_lock(&data)["shared"]["commit"], commit);
    assert_eq!(git_head(&data.join("plugins/shared")), commit);
}

#[test]
fn concurrent_partial_installs_preserve_both_package_records() {
    let root = concurrent_pm_fixture();
    let data = root.path().join("data");
    let origin = root.path().join("origin");
    let url = make_origin_repo(&origin);
    let commit = git_head(&origin);
    let blocked = root.path().join("first-verify");
    let attempted = root.path().join("second-attempted");
    let release = root.path().join("release-first");
    let first_script = format!(
        r#"
      local pm, paused = require("nefor-pm"), false
      pm.install({{{{name="first",url={},commit={},verify=function()
        if not paused then paused=true; test_barrier({}, {}) end
      end}}}})
    "#,
        lua_string(&url),
        lua_string(&commit),
        lua_string(blocked.to_string_lossy()),
        lua_string(release.to_string_lossy())
    );
    let mut first = PmWorker::start(root.path(), &data, &first_script);
    first.wait_for(&blocked);
    let mut second = PmWorker::start(
        root.path(),
        &data,
        &format!(
            "local pm = require('nefor-pm')\n{}{}",
            announce_lock_attempt(&attempted),
            install_statement(&url, &commit, "second")
        ),
    );
    second.wait_for(&attempted);
    std::fs::write(&release, b"continue").expect("release first install");
    first.finish();
    second.finish();
    let lock = package_lock(&data);
    assert_eq!(lock["first"]["commit"], commit);
    assert_eq!(lock["second"]["commit"], commit);
    assert_eq!(git_head(&data.join("plugins/first")), commit);
    assert_eq!(git_head(&data.join("plugins/second")), commit);
}

#[test]
fn waiting_install_observes_package_restored_after_failed_reconciliation() {
    let root = concurrent_pm_fixture();
    let data = root.path().join("data");
    let origin = root.path().join("origin");
    let url = make_origin_repo(&origin);
    let first_commit = git_head(&origin);
    let base = "local pm = require('nefor-pm')\n";
    let initial = install_statement(&url, &first_commit, "shared");
    PmWorker::start(root.path(), &data, &format!("{base}{initial}")).finish();
    std::fs::write(origin.join("README.md"), "replacement\n").expect("replacement source");
    run_git(&origin, &["add", "README.md"]);
    run_git(&origin, &["commit", "-m", "replacement", "--quiet"]);
    let second_commit = git_head(&origin);
    let blocked = root.path().join("failed-writer-paused");
    let attempted = root.path().join("waiter-attempted");
    let release = root.path().join("release-failure");
    let failure_script = format!(
        r#"{base}{}
      local ok, err = pcall(function() {} end)
      assert(not ok and tostring(err):find("fixture lock write rejected", 1, true))
    "#,
        pause_lock_write(&blocked, &release, true),
        install_statement(&url, &second_commit, "shared")
    );
    let mut first = PmWorker::start(root.path(), &data, &failure_script);
    first.wait_for(&blocked);
    let mut second = PmWorker::start(
        root.path(),
        &data,
        &format!("{base}{}{initial}", announce_lock_attempt(&attempted)),
    );
    second.wait_for(&attempted);
    std::fs::write(&release, b"continue").expect("release failing operation");
    first.finish();
    second.finish();
    assert_eq!(package_lock(&data)["shared"]["commit"], first_commit);
    assert_eq!(git_head(&data.join("plugins/shared")), first_commit);
    assert_eq!(
        std::fs::read_to_string(data.join("plugins/shared/README.md")).expect("restored package"),
        "root\n"
    );
}

#[test]
fn waiting_install_recovers_when_cached_writer_process_terminates() {
    let root = concurrent_pm_fixture();
    let data = root.path().join("data");
    let origin = root.path().join("origin");
    let url = make_origin_repo(&origin);
    let commit = git_head(&origin);
    let base = "local pm = require('nefor-pm')\n";
    let operation = install_statement(&url, &commit, "shared");
    PmWorker::start(root.path(), &data, &format!("{base}{operation}")).finish();
    let blocked = root.path().join("crashing-writer-paused");
    let attempted = root.path().join("waiter-attempted");
    let release = root.path().join("never-release");
    let mut first = PmWorker::start(
        root.path(),
        &data,
        &format!(
            "{base}{}{operation}",
            pause_lock_write(&blocked, &release, false)
        ),
    );
    first.wait_for(&blocked);
    let mut second = PmWorker::start(
        root.path(),
        &data,
        &format!("{base}{}{operation}", announce_lock_attempt(&attempted)),
    );
    second.wait_for(&attempted);
    first.terminate();
    second.finish();
    assert_eq!(package_lock(&data)["shared"]["commit"], commit);
    assert_eq!(git_head(&data.join("plugins/shared")), commit);
}

#[test]
fn reconciliation_retries_interrupted_acquisition_and_releases_failed_locks() {
    let data = concurrent_pm_fixture();
    let _guard = DataDirGuard::new(data.path());
    let lua = lua_with_pm();
    lua.load(r#"
      local pm = require("nefor-pm")
      local fcntl, errno = require("posix.fcntl"), require("posix.errno")
      local original, attempts = fcntl.fcntl, 0
      fcntl.fcntl = function(fd, operation, value)
        if operation == fcntl.F_SETLKW then
          attempts = attempts + 1
          if attempts == 1 then return nil, "fixture interrupted", errno.EINTR end
        end
        return original(fd, operation, value)
      end
      pm.install({})
      assert(attempts == 2, "interrupted acquisition must retry")
      fcntl.fcntl = function(fd, operation, value)
        if operation == fcntl.F_SETLKW then return nil, "fixture acquisition rejected", errno.EINVAL end
        return original(fd, operation, value)
      end
      local ok, err = pcall(pm.install, {})
      assert(not ok and tostring(err):find("fixture acquisition rejected", 1, true))
      fcntl.fcntl = original
      pm.install({})
      local spec = {name="recursive",dir=nefor.fs.data_root() .. "/source"}
      assert(nefor.fs.mkdir_p(spec.dir).ok)
      -- A verifier runs under the outer reconciliation lock. Recursing must
      -- fail before another handle can close and release that outer lock.
      spec.verify = function() pm.install({}) end
      local ok, err = pcall(pm.install, {spec})
      assert(not ok and tostring(err):find("recursive reconciliation", 1, true))
      spec.verify = nil
      pm.install({spec})
    "#).exec().expect("interruption, acquisition failure, and reentry keep lock lifecycle sound");
}
