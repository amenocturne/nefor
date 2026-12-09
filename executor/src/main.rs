//! Child-only Lua host for the engine. The staged engine path is
//! composition identity, not a command to invoke or the Lua ABI host.

#[cfg(unix)]
use nefor_launch::{identity, launch, log};
#[cfg(unix)]
use nefor_lua_executor::lua::{executor::ExecutorConfig, executor_child};

#[cfg(unix)]
fn run() -> anyhow::Result<i32> {
    use anyhow::ensure;
    use nefor_lua_executor::paths::DataDir;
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
    runtime.block_on(executor_child::run_composition(
        inputs.config.join("init.lua"),
        argv.to_vec(),
        ExecutorConfig {
            data_dir: DataDir::new(inputs.data.to_path_buf()),
            engine_executable: engine.to_path_buf(),
        },
    ))?;
    Ok(0)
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
