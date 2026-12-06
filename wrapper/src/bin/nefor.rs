//! The public `nefor`.
fn main() -> anyhow::Result<std::process::ExitCode> {
    nefor_wrapper::launch_installed()
}
