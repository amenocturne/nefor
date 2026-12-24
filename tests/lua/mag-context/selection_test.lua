-- What the first provider request of a worker carries with and without the
-- MAG context: `compose { mag_context = false }` for a worker without MAG
-- tools, the full MAG context otherwise. Both kinds of worker use the configured turn.
local json = nefor.json
nefor = {
  log = function(message) error(message) end,
  json = json,
  fs = { data_root = function() return "/fixture" end },
  opaque_id = function() return "mock-draft" end,
}

local context = require("libs.mag-context")
local turn = dofile(_repo_root .. "/tests/lua/mag-kernel/turn_fixture.lua")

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
local user = "First worker assignment."

assert(mag:compose(authored, { mag_context = true, workspace = "/w" })
  == mag:compose(authored, { workspace = "/w" }), "mag_context = true is the default")

local function first_request(id, schema, system, tools)
  local t = turn { provider = "mock-provider", system = system, tools = tools, schema = schema }
  t.fire(id, "Left", user)
  assert(#t.requests == 1, json.encode(t.done))
  local wire = t.requests[1]
  local view = assert(t.reader:context(wire.conversation_id, { provider = wire.provider, model = wire.model }))
  local request = { messages = view.messages, system = view.messages[1].content, tools = wire.tools }
  assert(#request.messages == 2 and request.messages[1].role == "system")
  assert(request.messages[2].role == "user" and request.messages[2].content == user)
  return request
end

local markers = { base, position, "# Reasoner mental model", "# MAG in Five Minutes",
  "# Nefor MAG in Five Minutes", "Full MAG Book:", "## Public modules",
  "# MAG workspace", "This workspace is yours alone.", runtime, skills }
for _, case in ipairs({
  { name = "text answer", workspace = { workspace = "/fixture/run/worker" } },
  { name = "typed answer", workspace = { workspace_parent = "/fixture/run" } },
}) do
  local schema = case.name == "typed answer" and { version = 2, root = { kind = "string" } } or nil
  local prefix = case.name .. ": "
  local ordinary_tools, author_tools = { "read_file" }, { "read_file", "mag-preview" }
  local plain = first_request(prefix .. "ordinary", schema,
    mag:compose(authored, { mag_context = false, trailing_sections = trailing }), ordinary_tools)
  assert(plain.system == table.concat({ base, position, runtime, skills }, sep), plain.system)
  for index = 3, 9 do assert(not plain.system:find(markers[index], 1, true), markers[index]) end

  local opts = { workspace = case.workspace.workspace, workspace_parent = case.workspace.workspace_parent,
    trailing_sections = trailing }
  local selected = first_request(prefix .. "selected", schema, mag:compose(authored, opts), author_tools)
  if case.name == "typed answer" then
    assert(table.concat(plain.tools, ",") == "read_file,write_output,submit_output")
    assert(table.concat(selected.tools, ",") == "read_file,mag-preview,write_output,submit_output")
  else
    assert(table.concat(plain.tools, ",") == "read_file")
    assert(table.concat(selected.tools, ",") == "read_file,mag-preview")
  end

  local last = 0
  for _, marker in ipairs(markers) do
    local at = assert(selected.system:find(marker, 1, true), marker)
    assert(at > last, marker .. " out of order")
    last = at
  end
end
