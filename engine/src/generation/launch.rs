//! Inputs shared by the private generation roles.

use std::{env, path::Path};

pub(super) fn private_args() -> impl Iterator<Item = std::ffi::OsString> {
    env::args_os().skip(1)
}

pub(super) fn utf8_args(
    args: impl Iterator<Item = std::ffi::OsString>,
) -> anyhow::Result<Vec<String>> {
    use anyhow::Context;
    args.map(|arg| arg.into_string().ok().context("non-UTF-8 private argv"))
        .collect()
}

pub(super) struct Inputs<'a> {
    pub config: &'a Path,
    pub data: &'a Path,
}

impl<'a> Inputs<'a> {
    pub(super) fn parse(args: &'a [String]) -> anyhow::Result<(Self, &'a [String])> {
        use anyhow::{bail, ensure};
        let [config, data, separator, argv @ ..] = args else {
            bail!("expected private config dir, data dir and --");
        };
        ensure!(separator == "--", "expected private argv separator");
        let (config, data) = (Path::new(config), Path::new(data));
        ensure!(
            config.is_absolute() && data.is_absolute(),
            "private launch requires absolute config and data directories"
        );
        Ok((Self { config, data }, argv))
    }
}

pub(super) const CHILD: &str = "--private-executor-child-v1";

/// Must be called before starting the runtime or any threads.
pub(super) unsafe fn export_paths(config: &Path, data: &Path) {
    // SAFETY: the calling entry point runs before starting any threads.
    unsafe {
        env::set_var("NEFOR_CONFIG_DIR", config);
        env::set_var("NEFOR_DATA_DIR", data);
    }
}
