# Building and packaging

How to build nefor and make an archive to give to others. To install it for yourself, see
[Installation](../examples/nefor-agent/docs/installation.md).

## What has to be there

- Linux or macOS with Bash, Git and a C compiler (`cc`): on Debian `build-essential git`, on
  macOS Apple's command-line developer tools. Debian's own Rust can be too old.
- Current [Rust](https://rustup.rs), [Just](https://just.systems) and [Bun](https://bun.sh).

CMake isn't needed: aws-lc-sys, which has the cryptography, is
built with the C compiler alone on these systems. When compiling for another system, or
with other options of that library, it may want more.

A build downloads Rust from `static.rust-lang.org`, crates from `index.crates.io`
and `static.crates.io`, and the MAG compiler from GitHub. The example agent gets
nefor and `da` from GitHub on first start using Git, curl, tar and `sha256sum` or `shasum`.

## An archive

```sh
just build package aarch64-apple-darwin tmp/package
```

makes `nefor-<target>/`, `nefor-<target>.tar.gz` and its `.sha256` in a new folder. A revision
as third argument packs that one instead of `HEAD`. The checkout has to be clean. It is
built in a checkout of its own, so nothing uncommitted gets in, and the target has
to be the system it runs on, because the program is asked for its version:
`aarch64-apple-darwin`, `x86_64-unknown-linux-gnu` or `aarch64-unknown-linux-gnu`.

`CARGO_TARGET_DIR` names a folder for the build, otherwise it is `target/package`. After a failure
remove the output folder before the next try.

What is in it:

```text
bin/nefor                       a link to share/nefor/plugins/nefor
share/nefor/plugins/            all programs: nefor, nefor-engine, nefor-lua-executor and the plugins'
share/nefor/plugins.manifest    their names
share/nefor/runtime/            Lua libraries, plugin clients and MAG workflows
share/nefor/examples/nefor-agent/    the example agent
RUNTIME.json, SHA256SUMS        what was built from what, and a checksum of every file
```

The programs find each other beside their real path, so the folder can be anywhere and `bin/nefor` can be
linked to. On macOS they are signed ad hoc: that shows that they are unchanged, not
who made them. The MAG plugin includes the compiler and its core modules. The example agent
still needs the network on first start to install its packages, including `da`.

`just test scripts` checks the archive and that programs with libraries other Macs don't have are
refused, and `just check flows F-startup/installed` that the agent runs from such a folder.

## A release

A pushed tag `v0.x.y` makes `.github/workflows/release.yml` build the three archives, publish them on
GitHub and update the Homebrew formula. `nightly` is built from `main` every day.
