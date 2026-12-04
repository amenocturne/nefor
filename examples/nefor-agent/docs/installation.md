# Installation

Nefor installs two things: runtime binaries and a user-owned Lua composition.
Installing or upgrading the runtime does not imply replacing the config.

## Compatibility

Published release artifacts currently cover:

| Platform             | Target                      |
| -------------------- | --------------------------- |
| macOS, Apple silicon | `aarch64-apple-darwin`      |
| Linux, x86-64        | `x86_64-unknown-linux-gnu`  |
| Linux, ARM64         | `aarch64-unknown-linux-gnu` |

Building from source may work on other Rust-supported systems, but those systems
are not exercised by the release artifact matrix. The example agent and source
installer expect a Unix-like environment and Git. Building requires the stable
Rust toolchain and Cargo; repository recipes require `just`.

The example agent pins a prebuilt `da` command classifier. In ordinary direct
runs the package loader obtains the pinned runtime and classifier on demand,
verifies the classifier release archive and caches both under `<data-dir>/packages`.
The classifier's Linux binaries require glibc 2.39 or newer; x86-64 also requires
an x86-64-v3 CPU. Intel macOS is not a target for this classifier build.

For the opt-in private source layout, installation runs the embedded
`run --prepare-packages` before publishing the installation. On a fresh store
this uses the same pinned loader and writes `packages/prepared.lock` atomically
only after preparation succeeds. The lock binds the selected revisions and the
bytes used from them: runtime Lua, MAG, plugin Lua trees and the classifier
executable. It records local preparation; it is not a signature.

The private Lua executor verifies this exact lock in process before exposing
any of those package paths or starting the composition. It does not run the
package loader, Git, the classifier executable, a downloader or a build as
part of package boot. A missing lock, changed bytes or a missing executable
stops that boot; prepare a fresh matching installation outside the executor.
An ordinary cache without the lock is not considered prepared. This check is
selected by the executor role, not by a frontend socket argument; ordinary
direct and embedded runs still use the ordinary loader.

The repository includes a Nix flake and Home Manager module, but this route is
**experimental**: it is not part of the release artifact matrix or the primary
installation checks. Build `.#nefor` and `.#nefor-agent` from the same clean
Git flake revision. A dirty or revision-less flake cannot build the installed
example agent; use a clean Git checkout or use `just run-example` for development.
Home Manager pairs the bundled example agent with its default engine. To use a
different engine, disable `programs.nefor.example.enable` and supply a matching
config yourself.

## Source checkout

This is the simplest complete install and the credential-free quick start:

```sh
git clone https://github.com/amenocturne/nefor.git
cd nefor
just install
```

The default `source` channel compiles the current checkout and stamps its
exact revision into the installed example. Artifact channels use the example agent
shipped with the selected engine, not the installer checkout:

```sh
just install latest   # Homebrew when available, otherwise latest stable tarball
just install nightly  # rolling nightly tarball
```

The second installer argument controls example agent replacement:

```sh
just install source safe   # default: preserve an existing config
just install source force  # delete and recopy ~/.config/nefor
```

`force` is destructive. Back up or version-control your config first. Older
artifacts without a matching full-revision example agent are rejected; use
`just install source` or a matching engine and example agent from `just package`.

If `${PREFIX:-$HOME/.local}/bin` is not already on `PATH`, add it in your shell
configuration:

```sh
export PATH="${PREFIX:-$HOME/.local}/bin:$PATH"
```

## Homebrew

Homebrew support is for stable artifacts only. Do not use `brew install --HEAD`
or copy an example agent from a HEAD keg by hand. For an unreleased checkout, use
`just install source` for a matched engine and example agent, or `just run-example`
for development without replacing your user config.

Install the stable engine and bundled plugins:

```sh
brew install amenocturne/tap/nefor
```

Homebrew does not create your user config. From a checkout containing this
installer, scaffold it from that formula's own keg:

```sh
keg=$(brew --prefix amenocturne/tap/nefor)
just install-example safe "$keg/bin/nefor" "$keg/share/nefor/examples/nefor-agent"
```

For a versioned formula use its formula name in `brew --prefix` and run that
keg's engine. The recipe checks the full revision before copying. If the keg
has no matching example agent (for example, an older release), use `just install
source` or the matching files from `just package` instead.

## Start

Launch from the working directory tools should inherit:

```sh
nefor
```

The installed example agent defaults to `mock-plugin` / `mock-model`, so first launch
needs no credentials. `nefor run` accepts example-agent-owned arguments such as
`--session`, `--prompt`, and `--mode`; engine path overrides remain global:

```sh
nefor --config /path/to/config --data-dir /path/to/data \
  run --mode safe
```

## Paths and precedence

| Purpose                      | Override                                                                    | Default                                           |
| ---------------------------- | --------------------------------------------------------------------------- | ------------------------------------------------- |
| Config containing `init.lua` | `--config`, then `NEFOR_CONFIG_DIR`                                         | `$XDG_CONFIG_HOME/nefor`, or `~/.config/nefor`    |
| Writable runtime data        | `--data-dir`, then `NEFOR_DATA_DIR`                                         | `$XDG_DATA_HOME/nefor`, or `~/.local/share/nefor` |
| Sessions                     | `NEFOR_SESSIONS_DIR`                                                        | `<data-dir>/sessions`                             |
| Plugin binaries              | Example agent executable helper                   | see [Distribution paths](distribution.md)    |
| Aggregate log file           | non-empty `NEFOR_LOG_STDERR`; otherwise `--log-file`, then `NEFOR_LOG_FILE` | `<data-dir>/logs/nefor.log`                       |

`NEFOR_LOG_STDERR` takes precedence over every file choice. Explicit file paths are used as selected, including relative paths; the engine creates their parent directories and does not relocate them under the data directory.

`NEFOR_DEV_DIR` is a deliberate live-checkout override used by `just run`, not a
normal installed-user setting. Once the engine commit matches checkout HEAD,
the example agent loads `package-loader/load.lua` from that checkout without cloning
Nefor. Installed distributions may set
`NEFOR_RUNTIME_ROOT` to their immutable runtime checkout.

The engine writes aggregate logs to `<data-dir>/logs/nefor.log` by default.
Provider data, including ChatGPT OAuth state when that provider is used, belongs
under the resolved data directory.

## Updating

- **Homebrew:** `brew upgrade nefor` updates the runtime. It does not replace
  `~/.config/nefor`.
- **Source:** update the checkout, then run `just install-nefor source`. This
  updates binaries only.
- **Stable/nightly artifact channel:** rerun `just install-nefor latest` or
  `just install-nefor nightly` from a checkout containing the installer.

Example agent updates are intentionally separate. After changing engine revisions,
update your config from the matching installed example agent and preserve your own
edits. `just install-example force` replaces the whole config with the checked
example agent for the engine under `${PREFIX:-$HOME/.local}`. For Homebrew, pass the
keg paths shown above.

Homebrew installations can be removed with `brew uninstall nefor`. The source
installer has no uninstall recipe; its printed install paths are the authority
for manually managed files.
