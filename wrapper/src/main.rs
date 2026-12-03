//! Explicit staging harness; this binary is not installed as `nefor`.
fn main() -> anyhow::Result<std::process::ExitCode> {
    nefor_wrapper::launch_staging()
}
