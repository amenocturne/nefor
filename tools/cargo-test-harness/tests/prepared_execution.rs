use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use nefor_cargo_test_harness::{
    execute_prepared_manifest, PreparedArtifact, PreparedArtifactRole, PreparedTestManifest,
    TestLane, MANIFEST_SCHEMA_VERSION,
};

#[cfg(unix)]
unsafe extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
}

const CONTROLLED_TIMEOUT_MILLIS: u64 = 200;
#[cfg(target_os = "macos")]
const PREPARED_FIXTURE_BUDGET: Duration = Duration::from_secs(3);
#[cfg(not(target_os = "macos"))]
const PREPARED_FIXTURE_BUDGET: Duration = Duration::from_secs(1);

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap()
        .to_path_buf()
}

fn temp_root(name: &str) -> PathBuf {
    let root = repository_root()
        .join("tmp/cargo-test-harness-tests")
        .join(format!("{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn manifest_rejects_a_missing_watchdog_helper() {
    let binary = std::env::current_exe().unwrap().canonicalize().unwrap();
    let root = repository_root().canonicalize().unwrap();
    let manifest = PreparedTestManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        lane: TestLane::Full,
        repository_root: root.clone(),
        target_dir: binary.parent().unwrap().to_path_buf(),
        artifacts: vec![artifact(
            "fixture-test",
            PreparedArtifactRole::TestExecutable,
            &binary,
            &root,
            None,
        )],
        doctest_targets: Vec::new(),
    };
    let error = manifest.validate().unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    assert!(error.to_string().contains("nefor-test-watchdog"));
}

#[test]
fn prepared_runner_aggregates_failure_timeout_and_later_success() {
    let root = temp_root("controlled-outcomes");
    let repository = repository_root().canonicalize().unwrap();
    let fixture = std::env::current_exe().unwrap().canonicalize().unwrap();
    let debug_dir = Path::new(env!("CARGO_BIN_EXE_nefor-cargo-test-harness"))
        .parent()
        .unwrap();
    let watchdog = debug_dir.join("nefor-test-watchdog").canonicalize().unwrap_or_else(|_| {
        panic!(
            "missing prepared watchdog {}; run this fixture through the canonical prepared full lane",
            debug_dir.join("nefor-test-watchdog").display()
        )
    });
    let descendant_pid = root.join("descendant.pid");
    let manifest = PreparedTestManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        lane: TestLane::Full,
        repository_root: repository.clone(),
        target_dir: debug_dir.parent().unwrap().to_path_buf(),
        artifacts: vec![
            artifact(
                "nefor-test-watchdog",
                PreparedArtifactRole::RuntimeHelper,
                &watchdog,
                &repository,
                None,
            ),
            fixture_artifact(
                "controlled-failure",
                &fixture,
                &repository,
                "fail",
                None,
                None,
            ),
            fixture_artifact(
                "controlled-timeout",
                &fixture,
                &repository,
                "hang",
                Some(CONTROLLED_TIMEOUT_MILLIS),
                Some(&descendant_pid),
            ),
            fixture_artifact(
                "post-failure-pass",
                &fixture,
                &repository,
                "pass",
                None,
                None,
            ),
        ],
        doctest_targets: Vec::new(),
    };
    let fixture_count = u32::try_from(manifest.tests().count()).unwrap();
    let deadline =
        PREPARED_FIXTURE_BUDGET * fixture_count + Duration::from_millis(CONTROLLED_TIMEOUT_MILLIS);
    let summary = execute_prepared_manifest(&manifest, deadline, &[], &root).unwrap();
    assert_eq!(summary.passed, 1);
    assert_eq!(summary.failed, 1);
    assert_eq!(summary.timed_out, 1);
    let descendant: i32 = fs::read_to_string(descendant_pid)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while process_exists(descendant) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !process_exists(descendant),
        "descendant {descendant} survived"
    );
    fs::remove_dir_all(root).unwrap();
}

fn fixture_artifact(
    name: &str,
    fixture: &Path,
    cwd: &Path,
    behavior: &str,
    timeout_millis: Option<u64>,
    pid_file: Option<&Path>,
) -> PreparedArtifact {
    let mut artifact = artifact(
        name,
        PreparedArtifactRole::TestExecutable,
        fixture,
        cwd,
        timeout_millis,
    );
    artifact.test_args = vec!["--exact".into(), "fixture_process_behavior".into()];
    artifact
        .environment
        .insert("NEFOR_PREPARED_FIXTURE".into(), behavior.into());
    if behavior == "pass" {
        artifact
            .environment
            .insert("NEFOR_PREPARED_FIXTURE_CWD".into(), cwd.as_os_str().into());
        artifact.environment.insert(
            "NEFOR_PREPARED_FIXTURE_TARGET".into(),
            Path::new(env!("CARGO_BIN_EXE_nefor-cargo-test-harness"))
                .parent()
                .and_then(Path::parent)
                .unwrap()
                .as_os_str()
                .into(),
        );
    }
    if let Some(pid_file) = pid_file {
        artifact.environment.insert(
            "NEFOR_PREPARED_FIXTURE_PID".into(),
            pid_file.as_os_str().into(),
        );
    }
    artifact
}

fn artifact(
    target: &str,
    role: PreparedArtifactRole,
    executable: &Path,
    cwd: &Path,
    timeout_millis: Option<u64>,
) -> PreparedArtifact {
    PreparedArtifact {
        package: "fixture".to_owned(),
        target: target.to_owned(),
        target_kind: vec!["test".to_owned()],
        executable: executable.to_path_buf(),
        cwd: cwd.to_path_buf(),
        role,
        test_args: Vec::new(),
        environment: BTreeMap::new(),
        timeout_millis,
    }
}

fn process_exists(pid: i32) -> bool {
    #[cfg(unix)]
    // SAFETY: signal zero checks process existence without delivering a signal.
    unsafe {
        kill(pid, 0) == 0
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

#[test]
fn fixture_process_behavior() {
    match std::env::var("NEFOR_PREPARED_FIXTURE").as_deref() {
        Ok("fail") => {
            println!("controlled fixture failure stdout");
            eprintln!("controlled fixture failure stderr");
            std::process::exit(7);
        }
        Ok("hang") => {
            let mut child = Command::new("sh").args(["-c", "sleep 30"]).spawn().unwrap();
            fs::write(
                std::env::var_os("NEFOR_PREPARED_FIXTURE_PID").unwrap(),
                child.id().to_string(),
            )
            .unwrap();
            let _ = child.wait();
        }
        Ok("pass") => {
            assert_eq!(
                std::env::current_dir().unwrap(),
                PathBuf::from(std::env::var_os("NEFOR_PREPARED_FIXTURE_CWD").unwrap())
            );
            assert_eq!(
                std::env::var_os("CARGO_TARGET_DIR").unwrap(),
                std::env::var_os("NEFOR_PREPARED_FIXTURE_TARGET").unwrap()
            );
        }
        Err(_) => {}
        Ok(other) => panic!("unknown controlled fixture behavior: {other}"),
    }
}
