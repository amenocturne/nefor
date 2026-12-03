//! Native entry point installed as `nefor` by participating distributions.
fn main() -> anyhow::Result<std::process::ExitCode> {
    nefor_wrapper::launch_installed()
}
