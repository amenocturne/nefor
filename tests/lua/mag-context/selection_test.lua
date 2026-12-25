-- What an agent's prompt has of MAG: nothing with `mag_context = false`, and otherwise all of
-- it, between the agent's own instructions and the sections at the end.
local context = require("libs.mag-context")

local mag_root = _repo_root .. "/mag"
local config = {
  reasoner_intro = "# Reasoner mental model\n\nFixture introduction.",
  guides = {
    { title = "MAG in Five Minutes", path = _mag_checkout .. "/book/01. core/00. MAG in Five Minutes.md" },
    { title = "Nefor MAG in Five Minutes", path = mag_root .. "/book/02. nefor/00. Nefor MAG in Five Minutes.md" },
  },
  book_path = _mag_checkout .. "/book/01. core/README.md",
  module_roots = { { name = "mag", path = _mag_checkout .. "/lib" },
      { name = "nefor-mag", path = mag_root .. "/lib" } },
  public_modules = { mag_root .. "/lib/nefor/contracts.mag" },
}
local mag = assert(context.new(config))
local sep = "\n\n---\n\n"
local base, position = "Shared worker system.", "Worker-specific system."
local authored = base .. sep .. position
local runtime, skills = "# Runtime Context\n\nFixture runtime.", "# Skills\n\nFixture skills."
local trailing = { runtime, skills }

assert(mag:compose(authored, { mag_context = true, workspace = "/w" })
  == mag:compose(authored, { workspace = "/w" }), "mag_context = true is the default")

local markers = { base, position, "# Reasoner mental model", "# MAG in Five Minutes",
  "# Nefor MAG in Five Minutes", "Full MAG Book:", "## Public modules",
  "# MAG workspace", "This workspace is yours alone.", runtime, skills }

local plain = mag:compose(authored, { mag_context = false, trailing_sections = trailing })
assert(plain == table.concat({ base, position, runtime, skills }, sep), plain)

local selected = mag:compose(authored, { workspace = "/fixture/run/worker", trailing_sections = trailing })
local last = 0
for _, marker in ipairs(markers) do
  local at = assert(selected:find(marker, 1, true), marker)
  assert(at > last, marker .. " out of order")
  last = at
end
