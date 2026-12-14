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
Rust toolchain and Cargo; repository recipes require current Just and Bun.

The example agent pins a prebuilt `da` command classifier. In ordinary direct
runs the package loader obtains the pinned runtime and classifier on demand,
verifies the classifier release archive and caches both under `<data-dir>/packages`.
The classifier's Linux binaries require glibc 2.39 or newer; x86-64 also requires
an x86-64-v3 CPU. Intel macOS is not a target for this classifier build.

The pins in `config/packages.lua` are the whole record of what is installed;
there is no lock file. A launch installs missing packages at startup, and stops
with git's or the build step's output if that fails. `nefor run
--prepare-packages` installs them ahead of time with the same loader; the source installer runs it before publishing the
installation. Installed packages are used as they are, without checking that
their files have not changed.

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
just install all
```

The default `source` channel compiles the current checkout and stamps its
exact revision into the installed example. Artifact channels use the example agent
shipped with the selected engine, not the installer checkout:

```sh
just install all latest   # Homebrew when available, otherwise latest stable tarball
just install all nightly  # rolling nightly tarball
```

The second installer argument controls example agent replacement:

```sh
just install all source safe   # default: preserve an existing config
just install all source force  # delete and recopy ~/.config/nefor
```

`force` is destructive. Back up or version-control your config first. Older
artifacts without a matching full-revision example agent are rejected; use
`just install all source` or a matching engine and example agent from `just build package`.

If `${PREFIX:-$HOME/.local}/bin` is not already on `PATH`, add it in your shell
configuration:

```sh
export PATH="${PREFIX:-$HOME/.local}/bin:$PATH"
```

## Homebrew

Homebrew support is for stable artifacts only. Do not use `brew install --HEAD`
or copy an example agent from a HEAD keg by hand. For an unreleased checkout, use
`just install all source` for a matched engine and example agent, or `just run-example`
for development without replacing your user config.

Install the stable engine and bundled plugins:

```sh
brew install amenocturne/tap/nefor
```

Homebrew does not create your user config. From a checkout containing this
installer, scaffold it from that formula's own keg:

```sh
keg=$(brew --prefix amenocturne/tap/nefor)
just install example safe "$keg/bin/nefor" "$keg/share/nefor/examples/nefor-agent"
```

For a versioned formula use its formula name in `brew --prefix` and run that
keg's engine. The recipe checks the full revision before copying. If the keg
has no matching example agent (for example, an older release), use `just install all
source` or the matching files from `just build package` instead.

## Start

Launch from the working directory tools should inherit:

```sh
nefor
```

The installed example agent defaults to `mock-plugin` / `mock-model`, so first launch
needs no credentials. `nefor run` accepts example-agent-owned arguments such as
`--session`, `--prompt`, and `--mode`; wrapper path overrides remain global:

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
| TUI diagnostics              | non-empty `NEFOR_LOG_STDERR`; otherwise `--log-file`, then `NEFOR_LOG_FILE` | `<data-dir>/logs/nefor.log`                       |

`NEFOR_LOG_STDERR` takes precedence over every file choice. Explicit file paths are used as selected, including relative paths; the wrapper creates their parent directories and does not relocate them under the data directory.

`NEFOR_DEV_DIR` is read at the top of the example's `init.lua`: it names a
nefor checkout to install nefor from instead of the pinned commit, which is
how `just run-example` develops against this repository. Other packages stay pinned.
After checking `nefor.engine.release_version`, the example loads
`package-loader/load.lua` from that checkout without cloning Nefor.
Leave `NEFOR_DEV_DIR` unset to use the installed distribution’s pin.

Headless runs keep all diagnostics, including `nefor.log` output, on stderr.
If the engine fails before the TUI starts, the wrapper also shows the startup
diagnostics on stderr alongside the log path when logging to a file.

Provider data, including ChatGPT OAuth state when that provider is used, belongs
under the resolved data directory.

## Updating

- **Homebrew:** `brew upgrade nefor` updates the runtime. It does not replace
  `~/.config/nefor`.
- **Source:** update the checkout, then run `just install nefor source`. This
  updates binaries only.
- **Stable/nightly artifact channel:** rerun `just install nefor latest` or
  `just install nefor nightly` from a checkout containing the installer.

Example agent updates are intentionally separate. After changing engine revisions,
update your config from the matching installed example agent and preserve your own
edits. `just install example force` replaces the whole config with the checked
example agent for the engine under `${PREFIX:-$HOME/.local}`. For Homebrew, pass the
keg paths shown above.

Homebrew installations can be removed with `brew uninstall nefor`. The source
installer has no uninstall recipe; its printed install paths are the authority
for manually managed files.
