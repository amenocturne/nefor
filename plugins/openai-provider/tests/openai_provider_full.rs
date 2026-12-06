macro_rules! openai_provider_bin_tests {
    () => {
        mod tests {
            use super::*;

            include!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/support/openai_provider_bin_test_support.rs"
            ));
            include!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/support/openai_provider_bin_full_support.rs"
            ));
            include!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/support/openai_provider_bin_full_tests.rs"
            ));
        }
    };
}

// At the crate root, as in the binary: the harness keeps the included `main`
// as an entry point, so everything it reaches stays live.
include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs"));
openai_provider_bin_tests!();
