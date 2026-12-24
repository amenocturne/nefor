use super::*;

#[test]
fn runtime_options_preserve_literal_arguments_and_empty_lists() {
    let lua = Lua::new();
    let nefor = lua.create_table().unwrap();
    for args in [vec!["--literal".to_owned(), "a b".to_owned()], vec![]] {
        install_runtime_options(&lua, &nefor, &args).unwrap();
        let runtime: Table = nefor.get("runtime").unwrap();
        assert_eq!(runtime.get::<Vec<String>>("argv").unwrap(), args);
    }
}

#[test]
fn a_config_can_require_the_files_beside_it() {
    let lua = new_composition_lua();
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("people")).unwrap();
    fs::write(dir.path().join("people/guest.lua"), "return 'a guest'").unwrap();
    let path = dir.path().join("init.lua");
    fs::write(&path, "seen = require('people.guest')").unwrap();
    load_init_chunk(&lua, &path).unwrap();
    assert_eq!(lua.globals().get::<String>("seen").unwrap(), "a guest");
}

#[test]
fn load_init_sets_the_canonical_config_directory() {
    let lua = new_composition_lua();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("init.lua");
    assert!(matches!(
        load_init_chunk(&lua, &path),
        Err(LuaError::InitLuaRead(_))
    ));
    fs::write(&path, "seen = NEFOR_CONFIG_DIR").unwrap();
    load_init_chunk(&lua, &path).unwrap();
    assert_eq!(
        lua.globals().get::<String>("seen").unwrap(),
        dir.path().canonicalize().unwrap().to_string_lossy()
    );
}

#[test]
fn load_init_reports_syntax_and_runtime_error_locations() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("init.lua");
    for (source, line) in [
        ("local x = 1\nx =", 2),
        ("local x = 1\nundefined_func()", 2),
    ] {
        fs::write(&path, source).unwrap();
        let Err(LuaError::InitLuaExec {
            location: Some(location),
            ..
        }) = load_init_chunk(&new_composition_lua(), &path)
        else {
            panic!("missing init error location for {source}");
        };
        assert_eq!(location.file, path);
        assert_eq!(location.line, line);
    }
}
