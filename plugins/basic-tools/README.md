# basic-tools

Reads and writes files, reads pictures and runs commands.

## From a config

Give [nefor-pm](../nefor-pm/lua/nefor-pm/init.lua) both the nefor repository for its
[`libs.json-lines-plugin`](../../lua/libs/json-lines-plugin/init.lua) and the folder
`plugins/basic-tools` in the same repository. The program comes with nefor, beside the engine.

```lua
local bin = nefor.engine.executable():match("^(.*)/")
local files
files = assert(require("basic-tools").start {
  program = bin .. "/basic-tools",
  limits = { result_bytes = 1024, edited_file_bytes = 1024, image_file_bytes = 1024,
    sent_image_bytes = 1024, command_output_bytes = 1024 },
  on_result = function(id, reply)
    print(id, reply.output or reply.error)
    files.child:close()
  end,
  on_exit = function(code) nefor.engine.exit(code) end,
})
assert(files.invoke("notes", "read_file", { path = "notes.txt" }))
```

Give each call a string id of its own. `invoke` returns true once the request is queued,
or nil and an error. For a command, `on_stream(id, line)` gets its output as it runs and
`files.cancel(id)` stops it. [A complete config](tests/files.lua) writes a file and reads it.

The [example agent](../../examples/nefor-agent/runtime/files/init.lua) uses
[`basic-tools.new`](lua/basic-tools/init.lua) to start the same client with its other programs.
It chooses `prepared_writes_only = true` so it can ask for approval before writing.
The [tools a model sees](../../examples/nefor-agent/runtime/files/tools.lua) are the agent's.
Commands are steps of a workflow (`nefor.shell` and `nefor.process` in MAG).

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
  If there is more, the answer ends with the offset to go on from. Folders, devices and binary
  files are errors.
- **`read_image`** `{ path, cwd? }`: PNG, JPEG, GIF or WebP, recognised by its bytes, as
  `{ type = "media", media_type, filename, data }` with the data in base64.
- **`write_file`** `{ path, new_string, old_string? }`: writes the whole file, or
  replaces the one place in it that has `old_string`.
- **`process.exec`** `{ argv, cwd, timeout }`: runs a program with these arguments, no shell.
- **`shell.script`** `{ script, cwd, timeout }`: runs `/bin/sh -c script`. For Bash,
  run `/bin/bash` with `process.exec`.
- **`capability.cancel`**: stops the command with this `id` and its process group.

A command has no input. Set `timeout` with `{ present, milliseconds }`. Without a limit
the command may run forever. The result includes `stdout`, `stderr` and a `termination`
of kind `code`, `signal` or `timeout`. A timeout returns the output collected so far
and the configured limit, for example `{"kind":"timeout","milliseconds":500}`.
A nonzero exit also returns a result. Cancellation ends the call with an error.

A command is over when its program ends. What a script has started with `&` by then goes on by
itself: nobody stops it, and what it prints is not in the result, so give a server a file to
print to (`server >server.log 2>&1 &`), or it can fail when it prints. To wait for something in
the background, end the script with `wait`. A command that is cancelled or takes too long is
killed with its process group; only what has left the group on purpose goes on.

## Limits

Whoever starts the program says how much is too much. Each of these has to be given:

- **`--read-file-max-bytes`**: the most one `read_file` can ask for.
- **`--edit-file-max-bytes`**: the largest file in which `write_file` replaces `old_string`.
- **`--image-file-max-bytes`**: the largest picture that `read_image` opens.
- **`--sent-image-max-bytes`**: a larger picture is made smaller until it fits.
- **`--command-output-max-bytes`**: of a longer stream of a command, the first and the last half
  of so many bytes are kept, and the number of bytes left out is noted between them.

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
