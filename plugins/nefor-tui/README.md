# nefor-tui

Draws the terminal and reads the keyboard and the mouse, as a library in `nefor`. It runs no
Lua and knows no chat: a config tells it what to draw, hears what the person did and decides
what that means.

How the terminal of the example agent is used is in
[its own guide](../../examples/nefor-agent/docs/using.md).

## How a config reaches it

`nefor` starts the config with `--channel PATH`, a Unix socket. The config connects with
`nefor.process.connect_unix_lines` and sends and gets one JSON object per line. The example's
[`connector.lua`](../../examples/nefor-agent/frontend/connector.lua) does it in 45 lines, and
[`nefor`'s README](../../wrapper/README.md) says how a config hands over to its next session.
The terminal stays open meanwhile, with what the person has typed.

## What a config sends

A screen is a tree of widgets:

```json
{"kind":"view","root":{"kind":"text","key":"reply","content":"Hello","wrap":"word"}}
{"kind":"append","key":"reply","text":" again"}
```

- **`view`** draws the whole tree. Widgets of the same kind with the same `key` stay what they
  are, with their scroll position and text. `{"kind":"kept"}` in the place of a child that
  didn't change saves sending it again; the example's
  [`display.lua`](../../examples/nefor-agent/frontend/display.lua) makes such views.
- **`append`** adds text to the text or Markdown widget with this `key`, which has to be unique.
- **`set_value`** `{ key, value, expected? }` replaces what is typed in a `text_input`, if it
  still is `expected`. The `value` of the widget in a view counts only when it first appears.
- **`frontend_error`** `{ message? }` shows an error over the screen; without a message it
  goes away.
- **`close`** `{ message? }` ends the terminal and then prints the message on stderr.

The widgets and their fields are in [`src/desc.rs`](src/desc.rs), with constructors for Lua in
[`lua/libs/tui/primitives.lua`](../../lua/libs/tui/primitives.lua). The commands, also those
for scrolling and copying, are in [`src/view_protocol.rs`](src/view_protocol.rs).

## What it sends

`{"input": { ... }}` for keys, typed text, clicks, scrolling and a new size; the list is in
[`src/input_protocol.rs`](src/input_protocol.rs). Typing, moving the cursor and scrolling happen
at once, without waiting for the config. A `text_input` with `clear_on_submit` is also emptied at
once when `Enter` sends its text.

A click says which widget it hit. Letting go of the button can come with the selected
text or the link that was clicked. Whether that is copied or opened is up to the config.
