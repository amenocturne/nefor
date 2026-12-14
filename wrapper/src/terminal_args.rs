pub(crate) const VALUE_FLAGS: &[&str] = &[
    "--frontend",
    "--prompt",
    "--session",
    "--resume",
    "--mode",
    "--format",
];

// The terminal frontend is the wrapper's; the config parses and validates the
// same argv. Package preparation, help and the CLI frontend never take the terminal.
pub(crate) fn wants_terminal(argv: &[String]) -> bool {
    if argv == ["--prepare-packages"] {
        return false;
    }
    let mut args = argv.iter().map(String::as_str);
    let mut frontend = "tui";
    while let Some(arg) = args.next() {
        if arg == "--help" {
            return false;
        }
        if VALUE_FLAGS.contains(&arg) {
            let value = args.next();
            if arg == "--frontend" {
                frontend = value.unwrap_or(frontend);
            }
        }
    }
    frontend == "tui"
}
