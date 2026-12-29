# Configuration

## Let the config tell the story

Start at `init.lua`. Show what gets installed, which components start and how
they connect. Keep editable choices together, apart from their implementation.
Make limits, routing, approvals and persistence visible. Don't hide choices in
search paths, import order or automatic registration.

## Compose, don't inherit

Each config builds its own application. Import focused mechanisms directly.
Moving an example's entire assembly behind a library call still leaves the
library making the decisions.

Could you build and run this config with all other configs and examples absent?

## Repeat decisions, not mechanisms

Two configs can make the same choice if either could choose differently.
Extract repetitive plumbing. Within a config define a tool or package once,
then pass the value where needed instead of repeating its name. Give components
their settings and dependencies rather than making them search for them.

## When a config chooses actors

Plain Lua is enough for many programs. In examples that use actors, each actor
keeps its own state and communicates through shared message types. Pass changes,
not copies of accumulated history. Match responses to requests explicitly
rather than depending on another actor's timing.
