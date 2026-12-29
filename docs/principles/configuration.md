# Configuration

## Let the config tell the story

Start at `init.lua`. Show what gets installed, which components start and how
they connect. Keep editable choices together, apart from their implementation.
Make defaults, limits, routing, approvals and persistence visible. Don't hide
selection in search paths, import order or automatic registration.

**Check:** Can a reader find and change the effective default without tracing library startup?

## Compose, don't inherit

Each config builds its own application. Import focused mechanisms directly,
not another config's modules. Packaging must not smuggle in that dependency.
Moving an example's entire assembly behind a library call still leaves the
library making the decisions.

**Check:** Could you build and run this config with all other configs and examples absent?

## Repeat decisions, not mechanisms

Writing the same choice in two configs is fine if either could choose differently.
Extract repeated work that offers no choice. Keep each mechanism usable on its
own, replaceable in part and optional as a whole.

**Check:** Can you replace one part without rebuilding the assembly or accepting unrelated defaults?

## Pass values, not names

Define a tool, message type or package once and pass the value where needed.
Resolve external names at the boundary. Give components their settings and
dependencies when constructing them. Keep package installation separate from
choosing and connecting installed components.

**Check:** Does changing one choice require keeping two independent definitions in sync?
