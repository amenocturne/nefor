# Workflows and tools

The lead can write MAG sources in its workflow workspace, preview what they would run, apply them, inspect their status, and stop runs. A fast run can return directly to `mag-apply`; a slower one delivers its result later. Workers use the same MAG tools. A worker that answers while a run it started is still going waits: that answer isn't its result. The run's result starts its next turn, and the answer it gives once all of them have ended is its result.

## MAG authoring settings

`config/mag-authoring.lua` lists what agents learn about MAG: the guides, the modules they
can import and the toolsets they can give to agents of a workflow. For each module it says
whether the prompt has its source or only its path. A module that isn't on the list isn't
mentioned. `runtime/prompts.lua` has the folders where imports are looked up; the compiler
uses the same ones.

What a node is, and which file does the work of each, is described in `nodes/init.lua`.

## Sidebar and run inspection

Use the sidebar to inspect runs and their nodes. The tool detail view shows tool arguments and results. Paste an image into a prompt or use `read_image` to read an existing image; the terminal supports copying selected content. Clicking a link opens it in the browser.

## Path references

Type `@path` to include a text file in a message. Paths are relative to the starting directory.
