# basic-tools

Reads and writes files, reads pictures and runs commands.

It knows nothing about nefor and has no tools for a model. Those are made in Lua,
[`lua/libs/basic-tools`](../../lua/libs/basic-tools/init.lua): `read_file`, `read_image`
and `write_file`. Commands are steps of a workflow (`nefor.shell` and `nefor.process` in MAG).

## Lines

It writes `{"ready":true}`, then answers one request per line, in the order in which they
finish:

```text
in:  {"id":"7","operation":"read_file","args":{"path":"README.md"}}
out: {"id":"7","output":"..."}
in:  {"id":"8","operation":"shell.script","args":{"script":"make","cwd":"/repo","timeout":{"present":false,"milliseconds":0}}}
out: {"id":"8","stream":"stdout","text":"...","skipped_bytes":0}
in:  {"id":"8","operation":"capability.cancel"}
out: {"id":"8","error":"..."}
```

An answer has `output` or `error`. A command also writes what it prints while it runs
(`stream`). A line that isn't a JSON object is reported on stderr and skipped.

## Operations

- **`read_file`** `{ path, cwd?, offset?, max_bytes? }`: a text file or a part of it, as UTF-8.
  If there is more, the answer ends with the offset to go on from. `--read-file-max-bytes` is
  the most one call can ask for. Folders, devices and binary files are errors.
- **`read_image`** `{ path, cwd? }`: PNG, JPEG, GIF or WebP, recognised by its bytes, as
  `{ type = "media", media_type, filename, data }` with the data in base64. A picture over
  5 MiB is made smaller; one over 50 MiB is an error.
- **`write_file`** `{ path, new_string, old_string? }`: writes the whole file, or
  replaces the one place in it that has `old_string`.
- **`process.exec`** `{ argv, cwd, timeout, stdin? }`: runs a program with these arguments, no
  shell.
- **`shell.script`** `{ script, cwd, timeout, stdin? }`: runs `/bin/sh -c script`. For Bash,
  run `/bin/bash` with `process.exec`.
- **`capability.cancel`**: stops the command with this `id`, and all it has started.

`timeout` is `{ present, milliseconds }`; without one, the command may run forever. The
result of a command has `stdout`, `stderr` and `termination`, an exit code or a signal. An exit
code other than 0 is a result, not an error. Of a stream longer than 1 MiB, the first and last
512 KiB are kept, and the number of bytes left out is noted between them.

## Writing after a question

A path can change between the question whether a file may be written and the
writing, for example when somebody replaces a folder with a link. So with
`--prepared-writes-only`, `write_file` is refused and a write takes two steps:

1. `write.prepare { cwd, args }` answers `{ handle, resolved }`, where `resolved` is the path
   with all links followed. The caller decides about that path.
2. `write.execute { handle, args }` writes, if the path still leads to the same file.
   `write.discard` forgets it.

## Stopping

When its stdin ends, it kills the commands it still runs, lets a write that has begun finish,
and exits.
