# Workflows and tools

The lead can write MAG sources in its workflow workspace, preview what they would run, apply them, inspect their status, and stop runs. A fast run can return directly to `mag-apply`; a slower one delivers its result later. Workers use the same MAG tools. A worker that answers while a run it started is still going waits: that answer isn't its result. The run's result starts its next turn, and the answer it gives once all of them have ended is its result.

## MAG authoring settings

The example selects its MAG module roots, build cache, guides, public modules,
and toolsets together in `init.lua`. The compiler and the lead and worker
prompts use the same ordered module roots. The public-module list says which
sources to embed and which paths to mention without embedding. Keep private
modules off that list.

## Sidebar and run inspection

Use the sidebar to inspect runs and their nodes. The tool detail view shows tool arguments and results. Paste an image into a prompt or use `read_image` to read an existing image; the terminal supports copying selected content. Clicking a Markdown link shows `Link: no action`; the example agent does not open links.

## Path references

Type `@path` to include a text file in a message. Paths are relative to the starting directory.
