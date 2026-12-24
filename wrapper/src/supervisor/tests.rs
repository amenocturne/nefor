use super::*;
use std::{fs, os::unix::fs::PermissionsExt};

#[test]
fn new_and_resumed_sessions_start_with_the_launch_choices() {
    let launch = crate::args::parse(
        [
            "resume",
            "-m",
            "p/m",
            "--effort",
            "high",
            "--permission-mode",
            "yolo",
        ]
        .map(OsString::from)
        .into(),
    )
    .unwrap();
    let args = LaunchArgs {
        initial: &launch.argv,
        overrides: &launch.overrides,
    };
    let choices = ["--mode", "yolo", "--model", "p/m", "--effort", "high"];
    assert_eq!(launch.argv, [&["--picker"][..], &choices].concat());
    let fresh = Session {
        resume: None,
        request_id: Some("new".into()),
    };
    assert_eq!(args.after_switch(&fresh), choices);
    let resumed = Session {
        resume: Some("saved".into()),
        request_id: Some("resume".into()),
    };
    assert_eq!(
        args.after_switch(&resumed),
        [&["--resume", "saved"][..], &choices].concat()
    );
}

#[test]
fn channel_socket_moves_to_the_short_root_when_tmpdir_is_too_long() {
    let base = tempfile::tempdir().unwrap();
    let mut long = base.path().to_path_buf();
    while long.as_os_str().len() <= sun_path_capacity() {
        long.push("a-deep-temporary-directory");
    }
    fs::create_dir_all(&long).unwrap();
    let short = tempfile::tempdir_in("/tmp").unwrap();
    let (directory, path) = socket_directory(&long, short.path()).unwrap();
    assert!(
        directory.path().starts_with(short.path()),
        "{}",
        path.display()
    );
    assert!(socket_fits(&path));
    assert_eq!(
        fs::metadata(directory.path()).unwrap().permissions().mode() & 0o777,
        0o700
    );
    std::os::unix::net::UnixListener::bind(&path).unwrap();
    let (directory, _) = socket_directory(short.path(), &long).unwrap();
    assert!(directory.path().starts_with(short.path()));
}
