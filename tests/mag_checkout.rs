//! Use the same checkout as the compiled plugin, without fetching or guessing Cargo paths.
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

pub(crate) fn root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let output = Command::new(env!("CARGO"))
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args(["metadata", "--format-version=1", "--locked", "--offline"])
            .output()
            .expect("run cargo metadata");
        assert!(
            output.status.success(),
            "cargo metadata: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let mag = metadata["packages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| {
                p["name"] == "mag" && p["source"].as_str().is_some_and(|s| s.starts_with("git+"))
            })
            .expect("locked MAG git dependency");
        Path::new(mag["manifest_path"].as_str().unwrap())
            .parent()
            .unwrap()
            .to_owned()
    })
}
