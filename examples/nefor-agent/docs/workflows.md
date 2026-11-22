# Workflows and tools

The lead can write MAG sources in its workflow workspace, preview what they would run, apply them, inspect their status, and stop runs. A fast run can return directly to `mag-apply`; a slower one delivers its result later. Worker tools also include `mag-await`.

## Sidebar and run inspection

Use the sidebar to inspect runs and their nodes. The tool detail view shows tool arguments and results. Paste an image into a prompt or use `read_image` to read an existing image; the terminal supports copying selected content. Link activation passes the destination verbatim as a `link.activate` event to the selected `config.active.chat_extension.on_event` handler. The example does not open links by default.

## Path references

Type `@path` to include a text file in a message. Paths are relative to the starting directory.
