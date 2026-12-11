use std::{fs, path::Path};

// Only the scratch copy gets a test entry point; leave the checkout untouched.
pub(crate) fn install(config: &Path) {
    let stock = config.join("stock-init.lua");
    let init = config.join("init.lua");
    if !stock.exists() {
        fs::rename(&init, &stock).expect("stage original example entry");
        fs::write(
            init,
            include_str!("../../../tests/fixtures/example-wrapper.lua"),
        )
        .expect("install example test wrapper");
    }
}
