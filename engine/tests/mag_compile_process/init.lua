-- An agent answers in 300 pieces while MAG builds a project, which waits for its manifest.
--
-- The Rust side holds the manifest back until the workflow of the agent has ended. What was asked
-- of MAG meanwhile is answered in its order. Everything goes to `result.json`.
local example = ROOT .. "/examples/nefor-agent"
package.path = table.concat({ example .. "/?.lua", example .. "/?/init.lua",
  ROOT .. "/lua/?.lua", ROOT .. "/lua/?/init.lua", package.path }, ";")
local actor = require("core.actor")
local emit_as = require("core.envelope").emit_as
actor.install()

local events = {}
local function finish(result, code)
  local file = assert(io.open(DIR .. "/result.json", "w"))
  file:write(nefor.json.encode { events = events, result = result })
  file:close()
  nefor.engine.exit(code)
end

-- === The model ===

-- The manifest has a reader once MAG builds, and then Rust makes the file `stream-provider`.
local function wait_for_the_build(mock)
  local deadline = os.time() + 15
  repeat
    local release = io.open(DIR .. "/stream-provider", "r")
    if release then return release:close() end
    assert(os.time() < deadline, "compiler did not open the project FIFO")
    mock.sleep(10)
  until false
end

actor.spawn(require("libs.compositors.provider").new("gpt", function(hooks)
  local mock = require("libs.mock-provider")
  return mock.start { name = "gpt", model = "gpt-test", chunk_codepoints = 262,
    on_ready = hooks.on_ready, on_exit = hooks.on_exit,
    respond = function()
      wait_for_the_build(mock)
      local lines = {}
      for i = 1, 300 do lines[i] = ("%04d:"):format(i) .. ("x"):rep(256) .. "\n" end
      return mock.text(table.concat(lines))
    end }
end, {}))

-- === MAG ===

local mag = require("nodes.mag_process")({
  BIN .. "/mag-plugin", "--nodes", example .. "/nodes/declarations.json", "--tool-gate", "tool-gate",
}, require("libs.private-bodies").new())
mag.on_exit = function(code) finish({ kind = "exit", code = code }, 1) end
actor.spawn(mag)
for _, node in ipairs(require("nodes")(mag, {
  actions = "actions",
  limits = { result_bytes = 32768, round_bytes = 98304, invalid_answers = 5 },
  system_prompt = function(config) return config.system end,
  agent_folder = function() return DIR .. "/agent" end,
  project_notice = function() end,
})) do
  actor.spawn(node)
end

-- === The story ===

local ROOTS = { MAG .. "/lib", ROOT .. "/mag/lib", ROOT .. "/examples/nefor-agent/mag/lib" }

local function emit(body) emit_as("test-driver", nil, body) end

local function load(id, entry)
  emit { kind = "mag.load", id = id, source_dir = DIR, entry = entry, module_roots = ROOTS }
end

local function build(id, folder)
  emit { kind = "mag.build", id = id, project_root = folder, entry = "program.mag", module_roots = ROOTS,
    cache_dir = DIR .. "/cache", no_cache = true }
end

local loaded = {} -- by what it answers
function loaded.initialize(answer)
  local model = { provider = "gpt", model = "gpt-test", compaction_policy = { kind = "Disabled" } }
  local snapshot = { provider = model.provider, model = model.model, compaction_policy = model.compaction_policy,
    profiles = { worker = model } }
  emit { kind = "mag.execute", id = "execute", run_id = "pressure", run_name = "pressure", session_id = "test-session",
    principal = "lead", artifact = answer.artifact, model_snapshot = snapshot }
end
loaded["sibling-load"] = function() load("broken-load", "broken.mag") end

local on = {}
on["mag.hello"] = function() load("initialize", "program.mag") end
on["mag.loaded"] = function(answer)
  if loaded[answer.in_reply_to] then loaded[answer.in_reply_to](answer) end
end
on["conversation.provider.invoke"] = function()
  build("held-build", DIR)
  build("sibling-build", DIR .. "/sibling")
  load("sibling-load", "program.mag")
  emit { kind = "mag.ping", id = "during-build" }
end
on["mag.run_result"] = function()
  -- Rust doesn't close the manifest before this.
  assert(io.open(DIR .. "/provider-settled", "w")):close()
end
on["mag.error"] = function(answer) finish(answer, answer.in_reply_to == "broken-load" and 0 or 1) end

local KEPT = { ["conversation.provider.event"] = true, ["mag.pong"] = true }
for kind in pairs(on) do KEPT[kind] = true end

actor.spawn { name = "test-driver", receive_msg = function(entry)
  local message = nefor.json.decode(entry.payload)
  local body = message.body
  if type(body) ~= "table" then return end
  if KEPT[body.kind] then events[#events + 1] = { from = message.from, body = body } end
  if on[body.kind] then on[body.kind](body) end
end }
