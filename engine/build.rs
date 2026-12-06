//! Export the Lua ABI from binaries that host native Lua modules. The build
//! identity is stamped by `nefor-launch`.

fn main() {
    // Ordinary native Lua modules resolve their Lua ABI against the host executable.
    // Keep this generic: compositions choose which modules to load.
    let export_dynamic = match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("linux") => Some("-Wl,--export-dynamic"),
        Ok("macos") => Some("-Wl,-export_dynamic"),
        _ => None,
    };
    if let Some(flag) = export_dynamic {
        println!("cargo:rustc-link-arg-bin=nefor={flag}");
        if std::env::var_os("CARGO_FEATURE_PRIVATE_EXECUTOR").is_some() {
            println!("cargo:rustc-link-arg-bin=nefor-private-executor={flag}");
        }
    }
}
