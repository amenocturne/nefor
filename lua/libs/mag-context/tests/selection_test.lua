-- What an agent's prompt has of MAG: nothing with `mag_context = false`, and otherwise all of
-- it, between the agent's own instructions and the sections at the end.
local context = require("libs.mag-context")

local guide = "# MAG in Five Minutes\n\nFrom the running compiler."
local mag_root = _repo_root .. "/plugins/mag"
local config = {
  reasoner_intro = "# Reasoner mental model\n\nFixture introduction.",
  guides = {
    { title = "Nefor MAG in Five Minutes", path = mag_root .. "/docs/workflows/00. Nefor MAG in Five Minutes.md" },
  },
  module_roots = { { name = "nefor-mag", path = mag_root .. "/lib" } },
  public_modules = { mag_root .. "/lib/nefor/contracts.mag" },
}
local mag = assert(context.new(config))
local sep = "\n\n---\n\n"
local base, position = "Shared worker system.", "Worker-specific system."
local authored = base .. sep .. position
local runtime, skills = "# Runtime Context\n\nFixture runtime.", "# Skills\n\nFixture skills."
local trailing = { runtime, skills }

assert(mag:compose(authored, { guide = guide, mag_context = true, workspace = "/w" })
  == mag:compose(authored, { guide = guide, workspace = "/w" }), "mag_context = true is the default")

local markers = { base, position, "# Reasoner mental model", guide,
  "# Nefor MAG in Five Minutes", "## Public modules",
  "# MAG workspace", "Each agent has its own workspace.", runtime, skills }

local plain = mag:compose(authored, { guide = guide, mag_context = false, trailing_sections = trailing })
assert(plain == table.concat({ base, position, runtime, skills }, sep), plain)

local selected = mag:compose(authored, { guide = guide, workspace = "/fixture/run/worker", trailing_sections = trailing })
local last = 0
for _, marker in ipairs(markers) do
  local at = assert(selected:find(marker, 1, true), marker)
  assert(at > last, marker .. " out of order")
  last = at
end
