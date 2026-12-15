//! Export the Lua ABI from the executor so native Lua modules resolve it
//! against the host executable.

#[path = "../build-version.rs"]
mod version;

fn main() {
    version::stamp();
    let export_dynamic = match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("linux") => Some("-Wl,--export-dynamic"),
        Ok("macos") => Some("-Wl,-export_dynamic"),
        _ => None,
    };
    if let Some(flag) = export_dynamic {
        println!("cargo:rustc-link-arg-bin=nefor-lua-executor={flag}");
    }
}
