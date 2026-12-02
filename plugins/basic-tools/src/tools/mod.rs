#[cfg(any(target_os = "macos", target_os = "linux"))]
mod prepared_write;
pub mod process;
pub mod process_exec;
pub mod read_file;
pub mod read_image;
pub mod shell_script;
pub mod write_file;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) mod write_preparations;

include!("runtime.rs");
