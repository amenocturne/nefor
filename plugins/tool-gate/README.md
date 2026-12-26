# tool-gate

Stands between those who call tools and those who run them, and decides whether a call
runs. It does not know what any tool does: the tool judges the call, and the gate turns that into
an answer according to the caller's policy and the permission mode.

It is a plain program with JSON lines. It writes `{"ready":true}`, reads bus messages as
`{"from", "body"}` and writes bodies. The [Lua client](lua/tool-gate/init.lua) calls
`on_message` for each one. The gate trusts its input and ignores who sent a message.

Give [nefor-pm](../nefor-pm/lua/nefor-pm/init.lua) both the nefor repository for its
[`libs.json-lines-plugin`](../../lua/libs/json-lines-plugin/init.lua) and the folder
`plugins/tool-gate` in the same repository. The program comes with nefor, beside the engine.

```lua
local bin = nefor.engine.executable():match("^(.*)/")
local gate = assert(require("tool-gate").start {
  program = bin .. "/tool-gate", deny = { "delete" },
  on_message = function(body) print(body.kind) end,
})
assert(gate.tell("reader", { kind = "tool-gate.set_mode", mode = "safe" }))
```

The [example's package list](../../examples/nefor-agent/config/packages.lua) loads
`plugins/tool-gate` from the local nefor checkout in development and from the commit
that built nefor when installed. Its [gate](../../examples/nefor-agent/runtime/gate.lua)
handles bus messages, announces `tool-gate.hello`, adds instruction reminders and checks how the tools appear in the terminal.

## What happens to a call

1. A caller sends `tool-gate.tool.invoke { id, name, args, approval_policy, allowlist? }`.
   `approval_policy` is the policy of the calling agent, `ReadOnly` or `Default`. A call without
   one is an error.
2. The gate sends `<source>.tool.prepare` with the same fields to whoever has the tool. The
   source checks the arguments, lets the tool judge the call and answers `tool.prepared
   { id, decision, reason? }`. The decision is `safe`, `unsure` or `denied`, the last two
   with a reason. Tools made with [`libs.tool`](../../lua/libs/tool/init.lua) do all of it.
3. The gate looks up the answer:

   | The tool says | `ReadOnly`, any mode | `Default`, safe | `Default`, auto | `Default`, yolo |
   | ------------- | -------------------- | --------------- | --------------- | --------------- |
   | safe          | run                  | run             | run             | run             |
   | unsure        | deny                 | ask             | deny            | run             |
   | denied        | deny                 | deny            | deny            | run             |

   - Run: `<source>.tool.invoke` under the same id. The source answers `tool.result`.
   - Ask: `chat.tool.permission_request { id, tool, args, approval_policy, reason? }`,
     answered with `tool.permission_response { id, decision }`. `"approve"` runs the call, with
     its `args` if it has some; anything else refuses it, with its `reason`.
   - Deny: `tool.result { error }` to the caller and `<source>.tool.cancel` to the source.

The table is `verdict` in [`src/policy.rs`](src/policy.rs), and nowhere else. A caller is
told why its call didn't run:

```text
tool `write_file` was not run: your approval policy is ReadOnly and it writes a file
```

If a source answers without a decision, or with "unsure" and no reason, the call ends with an error in
every mode. The gate doesn't guess.

## Which tools there are

A source sends `tool-gate.tools.advertise` with its tools; the gate publishes all of them as one
`tool.register`, each with its `owner`. Each tool needs a name, a parameter schema and a
[display contract](../../lua/nefor/tool_display.lua), which says how the chat shows its calls.
When an advertisement is wrong, the gate answers `tool-gate.advertise_error` and keeps what it
had.

A call can have an `allowlist`, the tools its caller may use. A tool that isn't on it
gets the same answer as one that doesn't exist, with the tools the caller has:

```text
unknown tool `bash`; available tools: read_file, mag-apply
```

## Other messages

- `tool-gate.set_mode { mode }` sets `safe`, `auto` or `yolo`; `tool-gate.mode_changed` says it
  happened.
- `tool-gate.tool.cancel { id }`: the caller's turn is over. A call that hasn't started doesn't
  run any more, and its caller gets an error that says so. If the person is being asked about it,
  the question is taken back with `chat.tool.permission_closed { id }`. A call that runs goes on
  to its end, and its caller gets the result. With `request_receipt: true`, the gate asks
  the source of a running call for an early reply via `<source>.tool.receipt_requested { id }`.
  A source that can hand back a receipt does so with its usual `tool.result`.
- `tool-gate.tool.kill { id }`: the caller is gone. The call ends also when it runs, with
  `<source>.tool.cancel` to its source.
- `tool.stream` is what a running tool prints; it is passed on to the caller.

## File calls of a workflow

MAG starts a file call itself once it is allowed, so that the call survives the node that made
it. Such an invoke has a `file_approval`, and its tool is one of the source given with
`--file-tool-source`. The gate decides as above, but instead of running the call it answers
`tool.file_allowed { id, args }`. If the program
behind that source stops, `tool.file_source_lost { dependency }` closes the open questions
and refuses every later call.

## Options

- `--deny TOOL`: no call of this tool runs, whatever it says. Can be repeated.
- `--file-tool-source SOURCE`: see above.
