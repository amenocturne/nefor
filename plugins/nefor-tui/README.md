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
- **`append`** adds text to the text or Markdown widget with this `key`.
- **`set_value`** `{ key, value, expected }` replaces `expected` in a `text_input` by `value`. What
  the person typed after it meanwhile stays, behind the new text, and an `input.change` says so.
  When something else is there, nothing happens.
- **`scroll_to`** `{ key, y }`, **`scroll_by`** `{ key, delta }`, **`scroll_into_view`** `{ key }`
  and **`scroll_reveal`** `{ key, start, finish }` move a list: to a row, by some, to its end, or as
  far as needed to show some of its rows.
- **`copy`** `{ text }` puts text into the clipboard.
- **`frontend_error`** `{ message? }` shows an error over the screen; without a message it
  goes away.
- **`close`** `{ message? }` ends the terminal and then prints the message on stderr.

These are in [`src/protocol.rs`](src/protocol.rs). The kinds of widgets are in
[`src/widget.rs`](src/widget.rs) and their fields in [`src/widgets`](src/widgets), with
constructors for Lua in [`lua/libs/tui/primitives.lua`](../../lua/libs/tui/primitives.lua). A color
is `"#rrggbb"`. A view that can't be read is named over the screen, and the one before it stays.

## What it sends

`{"input": { ... }}`, with one of these as its `kind`:

- **`key.a`**, **`key.ctrl_b`**, **`key.enter`** and so on: a key that no `text_input` took.
- **`input.change`** `{ value }` and **`input.submit`** `{ value }`: what is typed now, and what
  `Enter` sent.
- **`mouse.click`** and **`mouse.release`** `{ selected_text?, link? }`: the button went down, and up
  again after a drag over this text or on this link. Whether that is copied or opened is up to the
  config.
- **`mouse.wheel`** and **`scroll`** `{ target_key, scroll_y, scroll_y_max, viewport_height }`: the
  person or the config has scrolled a list, and this is where it is now. A wheel over no list has
  no fields.

A `text_input` with `pasted_images`, the path of a folder, also takes an image: `Ctrl+V` with one
in the clipboard saves it there as a PNG file and types its path at the cursor. The config sees
only the new text.

Typing, moving the cursor and scrolling happen at once, without waiting for the config, and a
`text_input` is emptied at once when `Enter` sends its text.
