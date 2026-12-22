use std::sync::Mutex;

mod support;

use support::ScopedEnvVar;

#[test]
fn scoped_env_restores_after_normal_completion() {
    static TEST_LOCK: Mutex<()> = Mutex::new(());
    const KEY: &str = "NEFOR_TEST_SCOPED_ENV_NORMAL";
    std::env::remove_var(KEY);
    {
        let _env = ScopedEnvVar::set(&TEST_LOCK, KEY, "temporary");
        assert_eq!(
            std::env::var_os(KEY).as_deref(),
            Some(std::ffi::OsStr::new("temporary"))
        );
    }
    assert_eq!(std::env::var_os(KEY), None);
}

#[test]
fn scoped_env_restores_during_unwind() {
    static TEST_LOCK: Mutex<()> = Mutex::new(());
    const KEY: &str = "NEFOR_TEST_SCOPED_ENV_UNWIND";
    std::env::set_var(KEY, "original");
    let result = std::panic::catch_unwind(|| {
        let _env = ScopedEnvVar::set(&TEST_LOCK, KEY, "temporary");
        panic!("deliberate unwind");
    });
    assert!(result.is_err());
    assert_eq!(
        std::env::var_os(KEY).as_deref(),
        Some(std::ffi::OsStr::new("original"))
    );
    std::env::remove_var(KEY);
}
