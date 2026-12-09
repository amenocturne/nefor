// Compile the production supervisor without exporting a test-only launcher API.
include!("../../src/lib.rs");

use anyhow::Context;
use std::{
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};
use supervisor::{supervise_matched, MatchedArtifacts};

fn main() -> anyhow::Result<()> {
    let broker = path("FIXTURE_BROKER")?;
    let executor = path("FIXTURE_EXECUTOR")?;
    let engine = path("FIXTURE_ENGINE")?;
    let revision = env::var("FIXTURE_REVISION")?;
    let data = path("FIXTURE_DATA")?;
    let config = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/installed_detached");
    let stock_config = env::var_os("FIXTURE_STOCK_CONFIG").map(PathBuf::from);
    let dev_dir = env::var_os("NEFOR_DEV_DIR").map(PathBuf::from);
    let artifacts = MatchedArtifacts {
        broker: &broker,
        executor: &executor,
        engine: &engine,
        revision: &revision,
        config: stock_config.as_deref().unwrap_or(&config),
        data: &data,
        dev_dir: dev_dir.as_deref(),
    };
    if let Some(config) = &stock_config {
        let mut frontend = std::process::Command::new(path("FIXTURE_TUI")?);
        frontend
            .arg("--script")
            .arg(config.join("chat/init.lua"))
            .arg("--lua-root")
            .arg(path("FIXTURE_RUNTIME")?.join("lua"))
            .env("NEFOR_CONFIG_DIR", config)
            .env("NEFOR_DATA_DIR", &data);
        assert_eq!(
            supervise_matched(artifacts, frontend, &[])?,
            ExitCode::SUCCESS
        );
        return Ok(());
    }
    let case = env::var("FIXTURE_CASE")?;
    let mut frontend = std::process::Command::new("/bin/sh");
    frontend
        .arg(config.join("frontend.sh"))
        .arg(&data)
        .arg(env::var_os("FIXTURE_JQ").context("FIXTURE_JQ")?);
    let args = ["--mode", "ask", "--", "opaque arg"].map(OsString::from);
    assert_eq!(
        supervise_matched(artifacts, frontend, &args)?,
        ExitCode::SUCCESS
    );
    if case == "plugin-exit" {
        let input = fs::read_to_string(data.join("frontend-input"))?;
        let frames: Vec<serde_json::Value> = input
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0]["boot"], "initial");
        assert!(frames[1]["executor_lost"].is_object());
        return Ok(());
    }
    let boots = fs::read_to_string(data.join("boots"))?;
    let [first, second]: [&str; 2] = boots
        .lines()
        .collect::<Vec<_>>()
        .try_into()
        .ok()
        .context("expected two boots")?;
    assert_ne!(first, second);
    assert!(!Path::new(first)
        .parent()
        .context("first generation directory")?
        .exists());
    assert!(!Path::new(second)
        .parent()
        .context("second generation directory")?
        .exists());
    assert_eq!(
        fs::read_to_string(data.join("frontend-boots"))?,
        "frontend\n"
    );
    let input = fs::read_to_string(data.join("frontend-input"))?;
    let frames: Vec<serde_json::Value> = input
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    match case.as_str() {
        "handoff" => assert_eq!(frames.len(), 1),
        "loss" => {
            assert_eq!(frames.len(), 3);
            assert_eq!(frames[0]["boot"], "initial");
            assert_eq!(
                frames[1]["executor_lost"]["generation"],
                Path::new(first)
                    .parent()
                    .and_then(Path::file_name)
                    .and_then(|name| name.to_str())
                    .context("first generation token")?
            );
        }
        _ => panic!("unknown fixture case"),
    }
    assert_eq!(
        frames.last().context("missing replacement display")?["boot"],
        "replacement"
    );
    assert!(!data.join("ambient-report").exists());
    Ok(())
}

fn path(key: &str) -> anyhow::Result<PathBuf> {
    Ok(PathBuf::from(
        env::var_os(key).with_context(|| key.to_owned())?,
    ))
}
