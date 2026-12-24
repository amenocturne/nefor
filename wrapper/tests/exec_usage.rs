use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// `nefor` beside stand-ins for its private executables; the engine only
/// records that it was started.
fn staged(root: &Path) -> Command {
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    // A hard link shares the built binary's inode and its code signature; a
    // byte copy is a fresh file macOS can SIGKILL on first exec under load.
    if !bin.join("nefor").exists() {
        fs::hard_link(env!("CARGO_BIN_EXE_nefor"), bin.join("nefor")).unwrap();
    }
    script(
        &bin.join("nefor-engine"),
        &format!("touch '{}'; exit 1", root.join("started").display()),
    );
    script(&bin.join("nefor-lua-executor"), "exit 1");
    let config = root.join("config");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("init.lua"), "").unwrap();
    let mut command = Command::new(bin.join("nefor"));
    command
        .arg("--config")
        .arg(&config)
        .arg("--data-dir")
        .arg(root.join("data"))
        .env_clear()
        .env("HOME", root)
        .stdin(std::process::Stdio::null());
    command
}

#[test]
fn unusable_control_socket_is_a_usage_error_before_any_engine() {
    let root = tempfile::tempdir().unwrap();
    let stale = root.path().join("control");
    fs::write(&stale, "left behind").unwrap();
    let output = staged(root.path())
        .args(["exec", "--control-socket"])
        .arg(&stale)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("control socket"),
        "{output:?}"
    );
    assert!(!root.path().join("started").exists());
    assert_eq!(fs::read_to_string(&stale).unwrap(), "left behind");

    let free = root.path().join("free");
    let output = staged(root.path())
        .args(["exec", "--control-socket"])
        .arg(&free)
        .output()
        .unwrap();
    assert!(root.path().join("started").exists(), "{output:?}");
    assert!(!free.exists(), "nefor removes the socket it bound");
}

#[test]
fn unwritable_output_file_is_a_usage_error_before_any_engine() {
    let root = tempfile::tempdir().unwrap();
    let exec = |file: &Path| {
        staged(root.path())
            .args(["exec", "--one-shot", "-o"])
            .arg(file)
            .arg("hello")
            .output()
            .unwrap()
    };
    for file in [
        root.path().to_path_buf(),
        root.path().join("missing/answer"),
    ] {
        let output = exec(&file);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("output file"),
            "{output:?}"
        );
        assert!(!root.path().join("started").exists());
    }

    let old = root.path().join("old");
    fs::write(&old, "last answer").unwrap();
    let new = root.path().join("new");
    for file in [&old, &new] {
        exec(file);
        assert!(root.path().join("started").exists());
        fs::remove_file(root.path().join("started")).unwrap();
    }
    assert_eq!(fs::read_to_string(&old).unwrap(), "last answer");
    assert!(!new.exists(), "a run without an answer leaves no file");
}
