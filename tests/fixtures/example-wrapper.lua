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

if not path then return dofile(stock) end

package.preload["frontend.chat.init"] = function()
  local chat = dofile(root .. "/frontend/chat/init.lua")
  local new = chat.new
  chat.new = function(...)
    local spec = new(...)
    spec.view = run("chat-view", spec.view)
    return spec
  end
  return chat
end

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

before([[local installed, packages = pcall(dofile]], [[
local fixture_checkouts_err
checkouts, fixture_checkouts_err = run_fixture("package-checkouts", checkouts)
if fixture_checkouts_err then return stop(fixture_checkouts_err) end
]])
after([[if programs_err then return stop(programs_err) end]], [[
local composition_result, composition_err = run_fixture("composition-start", chosen_providers)
if composition_err then return stop(composition_err) end
if composition_result == "stop-before-actors" then return nefor.engine.exit(0) end
]])
before([[local frontend = require("frontend.startup")]], [[
local _, actor_err = run_fixture("actor-start", agent.all)
if actor_err then return stop(actor_err) end
]])
before([[  actor.spawn(each)]], [[
  if each.watch_exit then
    local exit = each.on_exit
    each.on_exit = function(code) each.watch_exit(code, exit) end
  end
]])
after([[  if each.child then shutdown.started(each.name, each.child) end]], [[
  if each.watch_write then
    local child = assert(each.child)
    each.child = {
      write = function(_, line) return each.watch_write(line, child) end,
      close = function() return child:close() end,
      kill = function() return child:kill() end,
    }
  end
]])
after([[frontend.listen()]], [[
local _, opening_fixture_err = run_fixture("session-opening", {
  actors = agent.all, session_id = launch.session_id, producer_id = agent.sessions.producer_id(),
  request_id = frontend.request_id,
  sessions_root = settings.sessions_folder, current_session_id = agent.sessions.current_id,
  agentic_loop = agent.loop, basic_tools = agent.files,
})
if opening_fixture_err then return stop(opening_fixture_err) end
]])
after([[  frontend.admit_first_input(session_id)]], [[
  if session_id then
    local _, err = run_fixture("session-open", {
      actors = agent.all, session_id = session_id, module_roots = agent.module_roots, gate = agent.gate,
      basic_tools = agent.files, agentic_loop = agent.loop,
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
