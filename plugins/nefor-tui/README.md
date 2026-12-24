# nefor-tui

`nefor-tui` draws a widget tree and reads the terminal. It runs no Lua, accepts
no chat or bus messages, and has no built-in command bindings. `nefor` calls
`nefor_tui::run` once with input and display channels. It keeps the terminal
and queued input alive across session switches, relays frames to and from the
config socket, and closes display and awaits terminal restoration on exit.

## Display and input

One JSON object per line travels in each direction. The widget variants and
fields are defined by [`WidgetDescription`](src/desc.rs); the Lua
[widget constructors and encoder](../../lua/libs/tui/primitives.lua) produce
that data in the config. For example:

```json
{"kind":"view","root":{"kind":"text","key":"reply","content":"Hello","wrap":"word"}}
{"kind":"append","key":"reply","text":" again"}
```

A view goes through the reconciler, which preserves widget state by type
and key. In place of a child that did not change, a view can hold
`{"kind":"kept"}`: the child already on screen in that slot stays, with
everything in it. The example's [display.lua](../../examples/nefor-agent/frontend/display.lua)
builds such views, so a clock tick sends one row and not the transcript.

An append changes only an existing keyed Text or Markdown widget.
Use a unique key for an append target. A TextInput takes `value` only when
it mounts; its draft, caret, and selection survive views with the same
widget identity. To replace the draft, send `{ "kind": "set_value",
"key": "prompt", "value": "replacement" }`. An optional `expected` value
limits the replacement to a matching draft. With `clear_on_submit: true`,
Enter reports the submitted text and clears the native draft immediately. The terminal handles local layout,
editor cursor movement, and scrolling; scroll, copy, and close commands are
specified in [`view_protocol.rs`](src/view_protocol.rs).

The terminal sends `{"input": { ... }}` frames without waiting for a response.
A `frontend_error` command displays its `message` independently of the view;
omit `message` to clear it. A `close` command ends the terminal; its optional
`message` is printed to stderr once the screen is restored. Keys, text editing, mouse
click/release, scrolling, and resize messages are defined in
[`input_protocol.rs`](src/input_protocol.rs). Pointer events include the
terminal cell position and the widget key when hit testing finds one. A
release can include selected text or a Markdown link. The frontend actor
chooses what these events mean, including whether to copy, follow a link, or
request a different session. The wrapper handles session handoff separately
from display and input.

## Composing a chat interface

The [example frontend actor](../../examples/nefor-agent/frontend/actor.lua)
reduces input and local projections into the model, sends the view, and runs
the reducer's effects. Its [chat composition](../../examples/nefor-agent/frontend/chat/init.lua)
chooses status segments and commands. To draw something else, supply another
model and view or send widget descriptions directly.

## Example agent TUI

This guide describes the chat interface shipped in `examples/nefor-agent/`. It is not a contract for every Nefor configuration: the TUI engine supplies widgets, input, rendering, selection, clipboard-image handling, and link hit testing, while the example agent Lua composition chooses the commands, keys, workflow controls, session behavior, and permission policy documented here.

### The screen

The main pane is a Markdown transcript above a multiline prompt. The status line reports the active provider/model, reasoning effort, permission mode, context use, configured provider quota/cost values, and runtime state. `/usage` opens the configured provider-owned account values. Those values are separate from the context bar: quota and cost describe provider accounts or the current session, while context use describes the active model request. `Ctrl+B` opens a sidebar for live MAG workflows; `Tab` moves focus between the prompt and that sidebar. The sidebar reconstructs the logical node paths carried by compiled MAG artifacts, so compound stages expand recursively without deriving hierarchy from dotted runtime actor ids.

Send with `Enter`; insert a newline with `Shift+Enter`. While a turn is running, another submission is kept as one queued message. Repeated submissions coalesce into that queued entry rather than becoming separate pending turns. See the [key bindings](../../examples/nefor-agent/frontend/chat/controller.lua) (`/help` shows them) for steering and interruption.

The transcript deliberately favors semantic summaries:

- tool calls render as compact **receipts** rather than raw payload dumps;
- reasoning and tool details are collapsed until `Ctrl+O`;
- `Ctrl+R` reveals raw data for the latest expanded tool receipt; expanded receipts show stable short numbers, and `/raw N` offers newest-first completion to target one;
- selecting transcript text with the mouse copies it to the clipboard and shows a toast.

### Paths, images, and links

Type `@path` anywhere in a message to include a text file. Completion is cwd-relative, one directory level at a time; `Tab` applies a candidate. Paths containing spaces are quoted by completion. At submission, readable text files are inlined for the agent, with content beyond 16 KiB marked as truncated. Missing paths remain literal. See [workflows and tools](../../examples/nefor-agent/docs/workflows.md#path-references).

Paste an image from the system clipboard with `Ctrl+V` or `Super+V`. The TUI saves it as a PNG and inserts its absolute path into the prompt. This gives the agent a path it can inspect with `read_image`; it does not itself attach image bytes to the user message. Text paste continues through the normal prompt path. Image interpretation still depends on a vision-capable provider/model.

The terminal reports Markdown destinations on a matching click and release; the config decides whether to open one. The example agent does not open links.

### Sessions and context

Every real user submission is persisted to a JSONL session. `/new` (alias `/clear`) requests a fresh session and interrupts active work; the wrapper keeps the terminal open while it starts a new engine and frontend actor. The new actor builds its own session view. `/resume` opens the recent-session picker; `/resume <id>` switches directly and reconstructs canonical conversation state from the recorded session without re-running historical work. See [sessions and context](../../examples/nefor-agent/docs/sessions.md) before sharing a session directory between installations.

`/compact` asks the active provider/model to compact its model context. The full persisted transcript remains the fallback, and compaction does not mean the transcript was deleted or exported.

### Permissions

The example agent begins in `safe` unless this invocation explicitly selects another startup mode. `/safe`, `/auto`, and `/yolo` change the live mode. Read [permissions](../../examples/nefor-agent/docs/permissions.md) for the example’s tool and workflow approval policy.

### More

- [Commands](../../examples/nefor-agent/frontend/chat/slash.lua) and [keys](../../examples/nefor-agent/frontend/chat/controller.lua) — the example agent's slash commands and key bindings, which `/help` lists
- [Sessions and context](../../examples/nefor-agent/docs/sessions.md) — persistence, replay, resume, and compaction
- [Workflows and tools](../../examples/nefor-agent/docs/workflows.md) — sidebar, termination, paths, images, receipts, and links
- [Permissions](../../examples/nefor-agent/docs/permissions.md) — safe/auto/yolo and all approval paths
