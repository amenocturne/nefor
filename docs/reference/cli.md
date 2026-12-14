# CLI reference

The wrapper parses global options and forwards composition arguments to Lua.

## Wrapper grammar

```text
nefor [GLOBAL_OPTIONS]
nefor [GLOBAL_OPTIONS] run [CONFIG_ARG ...]
```

| Option | Meaning |
| --- | --- |
| `--config <DIR>` | Configuration directory containing `init.lua`. |
| `--data-dir <DIR>` | Writable runtime data root. |
| `--log-file <PATH>` | Capture engine and executor stderr in TUI mode only. |
| `-h`, `--help` | Wrapper help. |
| `-V`, `--version` | Build version. |

Bare `nefor` and `nefor run` start serve mode. Only `run` forwards trailing
arguments to Lua as `nefor.runtime.argv`. Every token after `run`, including a
hyphenated token, belongs to the composition. Put global options before `run`.

```sh
nefor --config ./my-config run --resume SESSION --mode safe
```

`nefor --resume SESSION` is invalid: session selection is not a global option.

## Forwarded composition arguments

Arguments after `run` are opaque strings owned by the selected `init.lua`.
The engine imposes no syntax or meaning on them.

The shipped agent example agent defaults to `tui` and accepts a startup-selected
noninteractive frontend over the same providers, loop, and sessions:

```sh
nefor run --frontend tui --prompt "question"
nefor run --frontend cli --prompt "question"
nefor run --frontend cli --resume SESSION --prompt "follow-up" --format json
nefor run --frontend tui --resume SESSION
```

CLI requires a nonempty `--prompt`; there is no implicit stdin read or REPL.
`--resume` is the documented session selector (`--session` remains an alias).
Contradictory selectors are usage errors. `--mode safe|auto|yolo` and `--yolo`
retain their normal permission meaning. CLI never automatically approves
interactive requests.

CLI `--format text|json` defaults to text. Text stdout is the final whole-request
answer plus a newline, not intermediate acknowledgments or replay. JSON returns
`session_id`, `request_id`, `status`, `answer`, and optional structured `error`.
The activated session ID and diagnostics go to stderr. Exit codes are success 0,
runtime/readiness/resume/persistence failure 1, usage 2, and interruption 130.
See the [frontend contract](../../lua/libs/cli/README.md) for composition and
completion semantics.

## Directory resolution

Configuration:

1. `--config`
2. `NEFOR_CONFIG_DIR`
3. `$XDG_CONFIG_HOME/nefor`, otherwise `~/.config/nefor`

Data:

1. `--data-dir`
2. `NEFOR_DATA_DIR`
3. `$XDG_DATA_HOME/nefor`, otherwise `~/.local/share/nefor`

## Diagnostics

The engine and Lua executor share stderr, including `nefor.log` output.
Headless runs leave it on stderr even when a log file is specified.
For TUI runs the wrapper selects the destination in this order:

1. non-empty `NEFOR_LOG_STDERR` selects stderr;
2. `--log-file` selects that exact path;
3. `NEFOR_LOG_FILE` selects that exact path;
4. `<data-root>/logs/nefor.log`.

Explicit file paths are not relocated under the data root. The wrapper creates
parent directories and exits with a diagnostic naming the selected path if it
cannot initialize logging.

If the engine fails while logging to a file, the wrapper prints the log path
on stderr. If the TUI has not started yet, it also copies the bytes appended
to the log during that launch to stderr so you can see the startup error.

Plugin executable and immutable runtime roots are selected by Lua distribution
helpers, not by the engine. The engine has no plugin-directory flag, discovery,
inventory, or installation-provenance concept; it executes the exact command
arrays registered by Lua. The wrapper exports resolved `NEFOR_CONFIG_DIR` and
`NEFOR_DATA_DIR` before composition and subprocess spawn.

## Version output

`nefor --version` reports the build version without starting the composition.
With a full revision from Git or clean Nix flake metadata,
` commit-g<full commit>` is appended to the version label unless the label
already ends in `-g<full commit>` or is the exact full hash. Builds without a
full revision use the existing version label.
In Lua, `nefor.engine.version()` returns the same full version without the
`nefor ` prefix; `nefor.version` is the version label alone.
`nefor.engine.release_version` is the workspace release version without build
metadata, for configs that declare engine compatibility.
