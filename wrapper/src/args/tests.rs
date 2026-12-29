use super::*;

fn attempt(args: &[&str]) -> Result<Launch, clap::Error> {
    parse(args.iter().map(OsString::from))
}

fn launch(args: &[&str]) -> Launch {
    attempt(args).unwrap()
}

#[test]
fn terminal_prompt_and_resume_are_config_inputs() {
    assert!(matches!(launch(&[]).frontend, Frontend::Tui));
    assert_eq!(launch(&["--", "--help"]).argv, ["--prompt", "--help"]);
    assert_eq!(launch(&["resume"]).argv, ["--picker"]);
    assert_eq!(launch(&["resume", "--last"]).argv, ["--last"]);
    assert_eq!(
        launch(&["resume", "abc", "--permission-mode", "yolo"]).argv,
        ["--resume", "abc", "--mode", "yolo"]
    );
}

#[test]
fn only_an_explicit_mode_overrides_the_config() {
    let implicit = launch(&[]);
    assert!(implicit.argv.is_empty());
    assert!(implicit.args_for_another(None).is_empty());
    assert_eq!(
        implicit.args_for_another(Some("id".into())),
        ["--resume", "id"]
    );
    let safe = launch(&["--permission-mode=safe"]);
    assert_eq!(safe.argv, ["--mode", "safe"]);
    assert_eq!(safe.args_for_another(None), ["--mode", "safe"]);
    assert_eq!(launch(&["exec"]).argv, ["--exec"]);
    assert_eq!(
        launch(&["exec", "--permission-mode=auto"]).argv,
        ["--exec", "--mode", "auto"]
    );
}

#[test]
fn another_session_starts_with_the_same_choices() {
    let launch = launch(&[
        "resume",
        "-m",
        "p/m",
        "--effort",
        "high",
        "--permission-mode",
        "yolo",
    ]);
    let choices = ["--mode", "yolo", "--model", "p/m", "--effort", "high"];
    assert_eq!(launch.argv, [&["--picker"][..], &choices].concat());
    assert_eq!(launch.args_for_another(None), choices);
    assert_eq!(
        launch.args_for_another(Some("saved".into())),
        [&["--resume", "saved"][..], &choices].concat()
    );
}

#[test]
fn preparation_keeps_only_paths() {
    let l = launch(&[
        "--config=c",
        "--data-dir",
        "d",
        "--log-file",
        "l",
        "-C",
        "w",
        "--prepare-packages",
    ]);
    assert_eq!(l.config, Some("c".into()));
    assert_eq!(l.data_dir, Some("d".into()));
    assert_eq!(l.log_file, Some("l".into()));
    assert_eq!(l.cd, Some("w".into()));
    assert!(matches!(l.frontend, Frontend::Prepare));
    assert_eq!(l.argv, ["--prepare-packages"]);
}

#[test]
fn exec_keeps_prompt_and_io_out_of_config_arguments() {
    let l = launch(&[
        "-m",
        "p/m",
        "exec",
        "--json",
        "resume",
        "--last",
        "  ü\n",
        "--screen",
        "--one-shot",
        "-o",
        "file",
        "--control-socket",
        "sock",
        "--effort=none",
    ]);
    assert_eq!(
        l.argv,
        ["--exec", "--last", "--model", "p/m", "--effort", "none"]
    );
    let Frontend::Exec(e) = l.frontend else {
        panic!()
    };
    assert!(e.json && e.screen && e.one_shot);
    assert_eq!(e.prompt.as_deref(), Some("  ü\n"));
    assert_eq!(e.output_last_message, Some("file".into()));
    assert_eq!(e.control_socket, Some("sock".into()));
}

#[test]
fn server_prompt_is_optional_even_on_resume() {
    for args in [
        &["exec"][..],
        &["exec", "resume", "--last"],
        &["exec", "resume", "id"],
    ] {
        assert!(matches!(
            launch(args).frontend,
            Frontend::Exec(ExecOptions { prompt: None, .. })
        ));
    }
    let l = launch(&["exec", "resume", "id", "message"]);
    assert_eq!(l.argv, ["--exec", "--resume", "id"]);
    assert!(matches!(l.frontend, Frontend::Exec(e) if e.prompt.as_deref() == Some("message")));
}

#[test]
fn safe_exec_explains_alternatives() {
    let err = attempt(&["exec", "--permission-mode=safe"]).unwrap_err();
    assert_eq!(err.exit_code(), 2);
    for phrase in ["manual approvals", "auto", "yolo"] {
        assert!(err.to_string().contains(phrase));
    }
}

#[test]
fn invalid_forms_are_usage_errors() {
    for args in [
        &["run"][..],
        &["login"],
        &["logout"],
        &["--frontend", "cli"],
        &["--mode", "auto"],
        &["--yolo"],
        &["--json"],
        &["--effort=max"],
        &["--prepare-packages", "exec"],
        &["resume", "id", "--last"],
        &["exec", "resume"],
        &["exec", "resume", "--last", "id", "prompt"],
        &["exec", ""],
        &["exec", "resume", "id", " "],
        &["exec", "resume", "--last", ""],
        &["exec", "--screen"],
        &["exec", "--one-shot"],
        &["exec", "--one-shot", " \n"],
        &["exec", "--one-shot", "resume", "id"],
    ] {
        assert_eq!(attempt(args).unwrap_err().exit_code(), 2, "{args:?}");
    }
}

#[test]
fn help_and_version_return_without_a_launch() {
    for args in [
        &["--help"][..],
        &["exec", "resume", "--help"],
        &["--version"],
    ] {
        assert_eq!(attempt(args).unwrap_err().exit_code(), 0);
    }
}

#[test]
fn launch_flags_with_values_are_the_ones_the_example_parses() {
    let mut sent = std::collections::BTreeSet::new();
    for args in [
        &[
            "-m",
            "p/m",
            "--effort",
            "low",
            "--permission-mode",
            "auto",
            "hi",
        ][..],
        &["resume", "id"],
        &["exec", "resume", "id"],
    ] {
        let argv = launch(args).argv;
        for pair in argv.windows(2) {
            let [flag, value] = pair else { unreachable!() };
            if flag.to_str().unwrap().starts_with("--")
                && !value.to_str().unwrap().starts_with("--")
            {
                sent.insert(flag.to_str().unwrap().to_owned());
            }
        }
    }
    let lua = mlua::Lua::new();
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../examples/nefor-agent/runtime/launch_arguments.lua"
    );
    let launch: mlua::Table = lua
        .load(std::fs::read_to_string(path).unwrap())
        .eval()
        .unwrap();
    let parsed = launch
        .get::<mlua::Table>("value_flags")
        .unwrap()
        .pairs::<String, mlua::Value>()
        .map(|pair| pair.unwrap().0)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(sent, parsed);
}
