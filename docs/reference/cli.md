# CLI reference

`nefor` opens a terminal by default. For scripts, use `exec --one-shot` to
wait for one answer or `exec` to keep the session open between turns.

```text
nefor [OPTIONS] [PROMPT]
nefor [OPTIONS] resume [ID | --last]
nefor [OPTIONS] exec [EXEC_OPTIONS] [PROMPT]
nefor [OPTIONS] exec [EXEC_OPTIONS] resume (ID | --last) [PROMPT]
nefor [OPTIONS] --prepare-packages
```

`resume` alone opens the example agent's picker. Without a screen, supply a
session ID or choose the latest session with `--last`. The positional argument
after `--last` in `exec resume` is a prompt, not a session ID.

```sh
nefor -C ./project 'Describe the layout'
nefor resume --last
nefor exec --one-shot -o answer.txt 'Summarize the changes'
nefor exec --one-shot --json resume --last 'What changed since then?'
```

## Shared options

- `-C DIR`, `--cd DIR`: change the working directory.
- `-m MODEL`, `--model MODEL`: choose `model` or `provider/model`.
- `--effort LEVEL`: `none`, `low`, `medium`, `high` or `xhigh`. `none` turns
  thinking off.
- `--permission-mode MODE`: `safe`, `auto` or `yolo`. Without this option, the
  config chooses the mode. The example agent uses `safe` in the terminal and
  `auto` in `exec`. `safe` needs manual approvals, so `exec` rejects it before starting
  the engine. In headless `auto`, the gate refuses uncertain calls without
  waiting for a person. The refusal is visible to the agent.
- `--config DIR`, `--data-dir DIR`, `--log-file PATH`: see below.
- `--prepare-packages`: install missing packages without starting a session.
- `-h`, `--help` and `-V`, `--version`: print and exit without loading Lua.

`-m`, `--effort` and `--permission-mode` apply to every session the process
opens, including ones started with `/new` and `/resume`. Changes made inside a
session stay in that session.

## Exec output and controls

By default stdout prints each completed lead answer once, even when the
provider does not stream. `-o FILE` or `--output-last-message FILE` replaces
that file with the latest answer. If the file cannot be written, `nefor` says so
before starting the engine and exits with status 2. Diagnostics go to stderr.

`--json` writes the events forwarded by the config as JSON lines, not a
single result object or the raw session log. Add `--screen` to also get what a
terminal would show, as lines with a `kind` such as `view`: they are many times
larger than the events. The example agent reports a
successful turn as, for example:

```json
{"type":"turn_finished","request_ids":["exec-4211-1766600000000000000-1"],"session_id":"…","status":"success","answer":"Hello"}
```

When the lead reads several prompts together, it gives one answer. The
`request_ids` array lists those prompts in submission order, even for
a single prompt. The control socket sends the same event.

It comes when no turn runs any more and no workflow of the lead does. If one of
the turns until then failed, `status` is `error` and `error` says why, also when
there is an answer. Treat request IDs as opaque.
Trouble that belongs to no turn, such as a tool that could not be registered
or an actor with a bug, is an event of its own; without `--json` it is a line on stderr:

```json
{"type":"error","title":"Tool advertisement rejected: extra","message":"Invalid display for broken: ..."}
```

A failure before the session opens, such as a bad option or a broken config, is
reported on stderr and by the exit status only.
It doesn't say whether the session was saved.

After the session is ready and any saved session has been read, the positional
prompt goes first. Without `--one-shot`, send further controls as one JSON object
per line on stdin, not as bare text. Examples:

```jsonl
{"type":"prompt","text":"Check the examples"}
{"type":"steer","text":"Focus on the installer"}
{"type":"cancel"}
{"type":"compact"}
{"type":"usage"}
{"type":"stop"}
```

`steer` nudges the lead after a tool round rather than submitting another
prompt. `cancel` interrupts the turn. `stop` ends the server; wait for
`turn_finished` before sending it if you want the answer. Malformed input
produces a diagnostic. EOF stops input, not the server. The replies to `compact`
and `usage` are part of the screen only, so read them with `--json --screen` or
through a control socket.

`--one-shot` never reads stdin, so it can run inside a shell's `while read`
loop. The prompt is always the argument; for a prompt from a file, use
`"$(cat prompt.txt)"`. Controls reach a one-shot run only through
`--control-socket`.

`--control-socket PATH` selects a local Unix socket instead of stdin. One
client can attach and send the same controls. It receives the config's current
projection first, then live events and the screen in order. A `view` event can be partial,
where `{"kind":"kept"}` stands for the child in that place of the last view;
attaching sends the full state first. `nefor` binds the socket before
starting the engine; if it cannot, for example because a file is left at
`PATH`, it exits with status 2.

## Exit status

- **0:** nothing went wrong that nefor itself has to answer for. A workflow
  that failed isn't such a thing: the lead reads that and goes on, and nefor
  doesn't judge its answer.
- **1:** a turn of the lead couldn't finish, for example because every retry of
  a request failed, also when a later turn was fine. Or something in nefor
  crashed: a program, or the Lua code of the config. Or the session couldn't be
  opened or saved. With `--one-shot`, also a run that was stopped before its
  answer. Without that option a failed turn doesn't end the process: the status
  waits until it is stopped. An error in the Lua code always ends it at once, and
  so does the end of a program that every turn needs, because an answer that
  waits for one of them would never come. The unanswered prompts fail with that
  error.
- **2:** usage or startup configuration error, including an `init.lua` that does
  not load or raises an error. `--one-shot` requires a nonblank
  positional prompt.
- **130**, **143**, **129:** exec interrupted by SIGINT, terminated by SIGTERM
  or hung up by SIGHUP, respectively, after flushing the session. A second
  signal while that flush is still running kills the engine and its process
  group without waiting, and exits with that signal's status.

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

The engine and Lua executor share stderr, including `nefor.log` output. They log
only warnings and errors unless `RUST_LOG` says otherwise: `RUST_LOG=info` adds
session openings and the end of each turn. What the example agent's programs
write to stderr is not part of it: the config appends it to
`<data-root>/logs/programs.log`, each line with the program's name.
Headless runs leave the engine and executor on stderr even when a log file is
specified.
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

## Version output

`nefor --version` prints the version, followed by ` commit-g<full commit>` when the build
knows its commit and the version doesn't name it already. In Lua, `nefor.engine.version()`
is the same without `nefor `, `nefor.version` lacks this last part, and
`nefor.engine.release_version` is only the number, for a config that checks what it runs on.
