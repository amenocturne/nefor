-- Installed as init.lua only in disposable test configs. Run the staged copy
-- of the example once, adding fixture calls beside the operations they observe.
local root = assert(NEFOR_CONFIG_DIR)
local stock = root .. "/stock-init.lua"
local path = os.getenv("NEFOR_TEST_EXAMPLE_FIXTURE")

local function run(phase, value)
  if not path then return value end
  local hook = assert(loadfile(path))()
  assert(type(hook) == "function", "example fixture must return a function")
  return hook(phase, value)
end

local function sidebar_runs()
  local nodes = {}
  for i = 1, 20 do
    nodes[string.format("fixture-%02d.member", i)] = {
      reasoner = "test-fixture", status = "pending", started_at_ms = 0, seq = i,
    }
  end
  return {
    ["sidebar-overflow-fixture"] = {
      run_id = "sidebar-overflow-fixture", run_name = "sidebar-overflow-fixture",
      principal = "test", total_nodes = 20, started_at_ms = 0, nodes = nodes,
      rejected = 0, noops = 0, actor_seq = 20,
    },
  }
end

local sidebar = os.getenv("NEFOR_TEST_SIDEBAR_OVERFLOW") == "1"
if path or sidebar then
  package.preload["frontend.chat.init"] = function()
    local chat = dofile(root .. "/frontend/chat/init.lua")
    local new = chat.new
    chat.new = function(...)
      local spec = new(...)
      if sidebar then spec.initial_state.runs = sidebar_runs() end
      local update = spec.update
      -- Flow fixtures historically wrap a message-first reducer.
      local reduce = run("chat-update", function(message, state) return update(state, message) end)
      spec.update = function(state, message)
        local next_state, effects = reduce(message, state)
        -- The stock reducer clears runs on a newly accepted session opening.
        if sidebar and next_state.session_producer_id ~= state.session_producer_id then
          next_state.runs = sidebar_runs()
        end
        return next_state, effects
      end
      spec.view = run("chat-view", spec.view)
      return spec
    end
    return chat
  end
end

if not path then return dofile(stock) end

local file = assert(io.open(stock, "rb"))
local source = assert(file:read("*a"))
assert(file:close())
local function replace_once(anchor, replacement)
  local first, last = source:find(anchor, 1, true)
  assert(first and not source:find(anchor, last + 1, true),
    "expected exactly one example fixture anchor in " .. stock .. ": " .. anchor)
  source = source:sub(1, first - 1) .. replacement .. source:sub(last + 1)
end
local function before(anchor, code) replace_once(anchor, code .. anchor) end
local function after(anchor, code) replace_once(anchor, anchor .. "\n" .. code:sub(1, -2)) end

local bootstrap = [[local packages, package_err = dofile(EXAMPLE_ROOT .. "/runtime/bootstrap.lua")(EXAMPLE_ROOT,
  settings.package_checkouts, prepare_packages)]]
replace_once(bootstrap, [[
local fixture_checkouts, fixture_checkouts_err = run_fixture("package-checkouts", settings.package_checkouts)
if fixture_checkouts_err then return stop_startup(fixture_checkouts_err) end
local packages, package_err = dofile(EXAMPLE_ROOT .. "/runtime/bootstrap.lua")(EXAMPLE_ROOT,
  fixture_checkouts, prepare_packages)]])
after([[local actor          = require("core.actor")]], [[
local composition_result, composition_err = run_fixture("composition-start", providers)
if composition_err then return stop_startup(composition_err) end
if composition_result == "stop-before-actors" then return nefor.engine.exit(0) end
]])
before([[if prepare_project_skills then]], [[
local _, actor_err = run_fixture("actor-start", actors)
if actor_err then return stop_startup(actor_err) end
]])
after([[if opening.listen then opening.listen() end]], [[
local _, opening_fixture_err = run_fixture("session-opening", {
  session_id = saved_id, producer_id = sessions.producer_id(),
  request_id = opening.request_id, resume_id = resume_id,
  sessions_root = settings.sessions_root, current_session_id = sessions.current_id,
  agentic_loop = agentic_loop, basic_tools = FILE_SOURCE,
})
if opening_fixture_err then return stop_startup(opening_fixture_err) end
]])
after([[  opening.admit_first_input(session_id)]], [[
  if session_id then
    local _, err = run_fixture("session-open", {
      session_id = session_id, module_roots = MAG_MODULE_ROOTS, gate = TOOL_GATE,
      basic_tools = FILE_SOURCE, agentic_loop = agentic_loop,
    })
    if err then
      io.stderr:write("nefor: example fixture failed: " .. tostring(err.message):gsub("%c", " ") .. "\n")
      shutdown.stop(1)
    end
  end
]])

-- Bind the fixture lexically; it is not an API or global of the example VM.
local function run_fixture(phase, value)
  local ok, result = pcall(run, phase, value)
  if not ok then return nil, { code = "example_fixture_failed", message = tostring(result) } end
  return result
end
return assert(load("local run_fixture = ...\n" .. source, "@" .. stock, "t"))(run_fixture)
