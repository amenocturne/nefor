-- What the first provider request of a worker carries with and without the
-- MAG context: `compose { mag_context = false }` for a worker without MAG
-- tools, the full MAG context otherwise. Real renderer, both worker
-- factories, conversation projection and the mock provider's request handler;
-- host bindings and compaction receipts are stubs. Which workers get which is
-- decided by lead-workflow from their tools (tests/lua/lead-workflow).
-- Driven by executor/tests/mag_context_test.rs, which sets `package.path` and
-- `_repo_root`.

local handlers = {}
nefor = {
  name = "mock-provider",
  on = function(kind, handle) handlers[kind] = handle end,
  on_ready_ok = function() end,
  emit = function(_, event) assert(event.event ~= "error", event.message) end,
  sleep = function() end,
  log = function(message) error(message) end,
  json = {
    mark_array = function(value) return value end,
    decode = function(value) assert(value == "null"); return nil end,
    encode = function(value) assert(value.type == "string"); return '{"type":"string"}' end,
  },
  typed_json = {
    schema = function() return { type = "string" } end,
    validate = function() error("unexpected validation in a first-request capture") end,
  },
  fs = { data_root = function() return "/fixture" end },
  opaque_id = function() return "mock-draft" end,
}

local context = require("libs.mag-context")
local store_api = require("libs.conversation-manager")
local projection = require("libs.conversation-manager.projection")
local transport = dofile(_repo_root .. "/tests/lua/mag-kernel/async_compaction_fixture.lua")
local mock = require("libs.mock-provider")
local captured = {}
mock.serve { duration_ms = 0, respond = function(request)
  assert(not captured[request.id])
  captured[request.id] = request
  return mock.text("captured")
end }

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

local function expect_error(fragment, opts)
  local ok, err = pcall(mag.compose, mag, authored, opts)
  assert(not ok and tostring(err):find(fragment, 1, true), tostring(err))
end
expect_error("mag_context must be a boolean", { mag_context = "no" })
expect_error("without MAG context takes no workspace", { mag_context = false, workspace = "/w" })
expect_error("without MAG context takes no workspace", { mag_context = false, workspace_parent = "/w" })
assert(mag:compose(authored, { mag_context = true, workspace = "/w" })
  == mag:compose(authored, { workspace = "/w" }), "mag_context = true is the default")

local function first_request(id, factory, system, tools)
  local store = store_api.new()
  local compaction = transport.disabled()
  local sent = 0
  local actor = assert(factory.construct(id, {
    provider = "mock-provider", model = "fixture-model", tools = tools, system = system,
    schema = { type = "string" }, output_type = "ok", error_type = "error",
    provider_error_type = "provider-error", tool_approval_policy = { constructor = "Default" },
    compaction_policy = { constructor = "Disabled" },
  }, function(message)
    if message.kind ~= "capability.invoke" then return end
    assert(message.class == "provider")
    sent = sent + 1
    assert(sent == 1, "expected one first provider request")
    local wire = message.request
    local view = assert(projection.context(store:peek(wire.conversation_id)))
    handlers["mock-provider.completion.request"] {
      request_id = id, request = { input = { messages = view.messages },
        model = wire.model, tools = wire.tools, tool_specs = wire.tool_specs },
    }
  end, {
    compaction = compaction.facet,
    conversation = { id = id, turn_id = id .. ":turn",
      provenance = { run_id = "fixture-run", actor_id = id }, emit = function(fact)
      local value, err = store:append(fact)
      assert(value, err and err.code)
    end },
  }))
  compaction.wrap(actor)
  actor.deliver { messages = { { tag = "generic-provider.ProviderOut",
    message = { messages = { { role = "user", content = user } } } } } }
  assert(sent == 1)
  local request = assert(captured[id])
  assert(#request.messages == 2)
  assert(request.messages[1].role == "system" and request.messages[1].content == request.system)
  assert(request.messages[2].role == "user" and request.messages[2].content == user)
  return request
end

local markers = { base, position, "# Reasoner mental model", "# MAG in Five Minutes",
  "# Nefor MAG in Five Minutes", "Full MAG Book:", "## Public modules",
  "# MAG workspace", "This workspace is yours alone.", runtime, skills }
for _, case in ipairs({
  { name = "llm", workspace = { workspace = "/fixture/run/worker" } },
  { name = "structured-output", workspace = { workspace_parent = "/fixture/run" } },
}) do
  local factory = require("factories." .. case.name)
  local prefix = case.name .. ": "
  local ordinary_tools, author_tools = { "read_file" }, { "read_file", "mag-preview" }
  local plain = first_request(prefix .. "ordinary", factory,
    mag:compose(authored, { mag_context = false, trailing_sections = trailing }), ordinary_tools)
  assert(plain.system == table.concat({ base, position, runtime, skills }, sep), plain.system)
  for index = 3, 9 do assert(not plain.system:find(markers[index], 1, true), markers[index]) end

  local opts = { workspace = case.workspace.workspace, workspace_parent = case.workspace.workspace_parent,
    trailing_sections = trailing }
  local selected = first_request(prefix .. "selected", factory, mag:compose(authored, opts), author_tools)
  if case.name == "structured-output" then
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
