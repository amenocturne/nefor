//! Child-only Lua host for the opt-in broker. The staged engine path is
//! composition identity, not a command to invoke or the Lua ABI host.

#[cfg(unix)]
#[path = "../src/generation/child.rs"]
mod child;
#[cfg(unix)]
#[path = "identity.rs"]
mod identity;

#[cfg(unix)]
#[path = "../src/generation/launch.rs"]
mod launch;
#[cfg(unix)]
#[path = "../src/log.rs"]
mod log;

#[cfg(unix)]
fn run() -> anyhow::Result<i32> {
    use anyhow::ensure;
    use nefor::paths::DataDir;
    use std::{env, path::Path};

    let args = launch::utf8_args(launch::private_args())?;
    let [role, revision, engine, inputs @ ..] = args.as_slice() else {
        anyhow::bail!(
            "expected private child role, revision, engine identity, config, data and --"
        );
    };
    ensure!(role == launch::CHILD, "expected private child role");
    identity::require_revision(revision)?;
    let engine = Path::new(engine);
    identity::not_self(&identity::executable(engine)?)?;
    let (inputs, argv) = launch::Inputs::parse(inputs)?;

    // SAFETY: no runtime or threads have been started.
    unsafe { launch::export_paths(inputs.config, inputs.data) };
    log::init(&log::resolve(None, inputs.data, |key| env::var(key).ok()))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    child::run(
        nefor::lua::executor_child::run_composition,
        &runtime,
        engine.to_path_buf(),
        inputs.config,
        DataDir::new(inputs.data.to_path_buf()),
        argv,
    )
}

#[cfg(unix)]
fn main() -> anyhow::Result<()> {
    std::process::exit(run()?);
}

#[cfg(not(unix))]
fn main() {
    eprintln!("the private executor requires Unix");
    std::process::exit(1);
}
