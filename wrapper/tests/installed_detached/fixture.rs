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
use supervisor::{supervise, ChannelArgument};

fn main() -> anyhow::Result<()> {
    let engine =
        std::process::Command::new(env::var_os("FIXTURE_ENGINE").context("FIXTURE_ENGINE")?);
    let revision = env::var("FIXTURE_REVISION")?;
    let data = PathBuf::from(env::var_os("FIXTURE_DATA").context("FIXTURE_DATA")?);
    let case = env::var("FIXTURE_CASE")?;
    let config = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/installed_detached");
    let mut frontend = std::process::Command::new("/bin/sh");
    frontend
        .arg(config.join("frontend.sh"))
        .arg(&data)
        .arg(env::var_os("FIXTURE_JQ").context("FIXTURE_JQ")?);
    let args = ["--mode", "ask", "--", "opaque arg"].map(OsString::from);
    assert_eq!(
        supervise(
            engine,
            Some(frontend),
            ChannelArgument::InstalledDetached {
                revision: &revision,
                config: &config,
                data: &data,
                initial_args: &args,
            }
        )?,
        ExitCode::SUCCESS
    );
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
