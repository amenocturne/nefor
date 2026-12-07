//! Composition identity supplied by the wrapper. Sessions run in the private broker.

fn main() -> std::process::ExitCode {
    eprintln!("nefor-engine is private; run nefor instead");
    std::process::ExitCode::FAILURE
}
