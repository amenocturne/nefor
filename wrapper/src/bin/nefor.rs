use std::io::{self, Write};
use std::process::ExitCode;

fn main() -> ExitCode {
    match nefor_wrapper::launch() {
        Ok(status) => status,
        Err(error) => {
            let _ = writeln!(io::stderr(), "Error: {error}");
            ExitCode::FAILURE
        }
    }
}
