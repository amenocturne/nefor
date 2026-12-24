# Source-install prerequisites

`just check source-install` is the local, zero-argument prerequisite API.
It exits nonzero with the missing program or unusable Rust toolchain on stderr.
It neither installs packages nor downloads anything. Both source installers run
it before building Rust or pruning existing installed binaries. Network failures
can still occur afterwards.

## Installed prerequisites

Supported native hosts are Linux and macOS. Install these before source installation:

- Git, current Just and Bun, jq (the source installer enumerates plugin binaries from Cargo metadata),
  current Rust stable with Cargo, and a C compiler (`cc`).
- Bash and ordinary Unix file utilities.

On Debian trixie that is `build-essential git jq` plus current Just, Bun and Rust
stable installed separately (Debian's Rust may lag locked crate requirements).
On macOS the compiler comes with Apple's command-line developer tools.

The locked aws-lc-sys 0.44.0 uses its C compiler builder on native Linux/macOS
with shipped bindings and default static crypto features. Its Cargo `cmake`
dependency alone does not require the CMake executable. Non-default AWS-LC
settings (FIPS, no-asm, dynamic libraries, bindgen, explicit CMake builder) or
cross-compilation may require additional tools; this native-host lane does not
validate those configurations. Build/test-lane tools (bun, ripgrep, managed
TUI driver, etc.) are separate; see [testing](testing.md).

The example agent's first start installs its packages with `nefor-pm`: Git for
the pinned checkouts, and curl, tar and `sha256sum` or `shasum` for the prebuilt
`da` release its build step downloads.

## Declared network inputs

A fresh complete source build needs the locked Cargo crates
(**index.crates.io**, **static.crates.io**). Acquiring source uses **github.com**;
provisioning Rust uses **static.rust-lang.org** (and rustup distribution endpoints).
Those inputs are not covered by local preflight. First-start package installs
(nefor, MAG and da from **github.com**) and providers have independent network inputs.
Corporate egress/TLS policy can reject any of these; no certificate verification
is disabled and no undocumented mirror fallback is attempted.

The deterministic `just test source-prerequisites` covers simulated discovery
and failure paths.

## Pinned native runtime packaging

`just build package TARGET OUTPUT [REVISION]` builds the complete runtime and creates
`OUTPUT/nefor-TARGET/`, `nefor-TARGET.tar.gz` and its `.sha256` sidecar. The
output directory must be absent; relative paths resolve against the producer
checkout. Revision defaults to committed HEAD and may be a tag, branch or commit.
No prepared inventory, binary directory or manually managed worktree is needed.

The producer must be clean and committed. It resolves the source to an immutable
commit, creates and removes its own detached checkout, always runs the locked
release workspace Cargo build, signs Darwin executables, and packs what
`tools/bundle-release.sh` lays out. Source payload bytes come only from the
selected revision.
`RUNTIME.json` records separate source and producer commits, target,
plugin list, exact engine stamp and native minimum OS on macOS. `SHA256SUMS`
lists every file including the metadata. The only symlink is `bin/nefor`.
Ad-hoc signatures prove integrity, not publisher authentication.

Supported targets are native-only: `aarch64-apple-darwin`,
`x86_64-unknown-linux-gnu`, and `aarch64-unknown-linux-gnu`. Host mismatch fails
before building: packaging runs the built `nefor` to ask for its version.
Install the prerequisites listed above; on macOS, `otool` and `codesign` come with
Apple's command-line developer tools. Packaging never installs host
tools. The normal Rust build environment remains supported. Caller-provided
`NEFOR_VERSION_OVERRIDE` is rejected; the producer derives a full-commit Git
description for the build stamp itself, including when building historical
source or an exact tag.
`CARGO_TARGET_DIR` selects an optional build cache (relative to the producer);
otherwise `target/package` is used. Cached binaries never bypass Cargo.
A failed command can leave a partial output directory, which cannot be reused.

This is runtime-only packaging. It does not extend the canonical payload with
composition-selected packages such as da; fresh offline work startup still
requires that separate distribution decision. No hidden cache seed is supplied.
Runtime packaging includes no WORK configuration, classifier package, provider
credentials, user overlays, or destination activation logic. Those belong to
the consuming distribution. Execution on the build host does not prove
execution on the oldest OS described by load commands.

`just test package-release` checks the metadata, the checksums and the refusal of
programs that need libraries other Macs don't have, without building nefor.
