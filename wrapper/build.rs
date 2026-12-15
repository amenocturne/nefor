#[path = "../build-version.rs"]
mod version;

fn main() {
    version::stamp();
}
