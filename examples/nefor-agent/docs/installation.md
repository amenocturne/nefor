# Installation

> 0.5.0 is not released yet. Until it is, install from a checkout.

There are two things to install: nefor's programs, and a copy of the example agent as your
config. Updating the programs never touches the config.

## From a checkout

You need Linux or macOS, Git, a C compiler, and current versions of
[Rust](https://rustup.rs), [Just](https://just.systems) and [Bun](https://bun.sh).

```sh
git clone https://github.com/amenocturne/nefor.git
cd nefor
just install all
```

This builds nefor, puts the programs into `~/.local/share/nefor/bin` with a link to `nefor` in
`~/.local/bin`, copies the example agent to `~/.config/nefor`, and downloads what the agent
needs. If `~/.config/nefor` exists already, it stays as it is; `just install all source force`
**deletes it** and copies the example again.

Add `~/.local/bin` to `PATH` if it isn't there. Then start `nefor` in the folder you want to
work in.

## A released version

```sh
just install all latest    # with Homebrew if you have it, otherwise the archive from GitHub
just install all nightly   # the archive of the last nightly build
```

Archives exist for macOS on Apple silicon (`aarch64-apple-darwin`) and for Linux
(`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`). You still need a checkout for these
commands, with Just and Bun, but no Rust.

With Homebrew alone, copy the config yourself, from the same version as the programs:

```sh
brew install amenocturne/tap/nefor
mkdir -p ~/.config
cp -R "$(brew --prefix amenocturne/tap/nefor)/share/nefor/examples/nefor-agent" ~/.config/nefor
```

## What the first start downloads

`config/packages.lua` pins `da` and loads nefor’s libraries and plugins from the commit
that `nefor` was built from. The MAG plugin contains the compiler and core modules.
What is missing is downloaded into `plugins/` of the data folder; if that fails, the start stops and shows why. `nefor --prepare-packages` does only
this. When these versions are installed, a start needs no network for them.

`da` decides which commands are safe. It comes as a finished program, from GitHub with
`curl`, and its checksum is verified. On Linux it needs glibc 2.39, and on x86-64 a CPU of
level x86-64-v3. There is none for Macs with an Intel processor.

## Updating

Update the programs with `git pull` and `just install nefor`, with `just install nefor latest`,
or with `brew upgrade nefor`. The next start gets the libraries and plugins that belong to it.

Your config belongs to the version it was copied from. Until 1.0, a new minor version
(0.5, 0.6) can change what a config has to say; the
[changelog](../../../CHANGELOG.md) begins with that. Take over the new example and put your
changes back in: they are easiest to find when `~/.config/nefor` is a Git repository.

To remove nefor, run `brew uninstall nefor`, or delete `~/.local/bin/nefor` and
`~/.local/share/nefor`. The latter also has your sessions.

## Where things are

|          | Default                                        | To change it                             |
| -------- | ---------------------------------------------- | ---------------------------------------- |
| Config   | `$XDG_CONFIG_HOME/nefor` or `~/.config/nefor`  | `--config`, `NEFOR_CONFIG_DIR`           |
| Data     | `$XDG_DATA_HOME/nefor` or `~/.local/share/nefor` | `--data-dir`, `NEFOR_DATA_DIR`         |
| Sessions | `sessions/` in the data folder                 | `sessions_folder`, `NEFOR_SESSIONS_DIR`  |
| Log      | `logs/` in the data folder                     | [CLI reference](../../../docs/reference/cli.md#diagnostics) |

To let an installed config use the libraries of a checkout instead of a download, set
`NEFOR_DEV_DIR` to the checkout. `just run-example` does that.
