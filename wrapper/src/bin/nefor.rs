use std::process::ExitCode;

fn main() -> ExitCode {
    match nefor_wrapper::launch() {
        Ok(status) => status,
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::FAILURE
        }
    }
}
