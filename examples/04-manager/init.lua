-- Who writes the next workflow? The manager has just one tool, mag(program).
-- Read main.mag to see who the manager is. Read lib/manager.mag to see why
-- it can put another agent just like itself in a program.
local repo = assert(os.getenv("NEFOR_DEV_DIR"),
  "Set NEFOR_DEV_DIR to the Nefor checkout or run 'just run-example 04-manager'")
local workshop = repo .. "/examples/03-workshop"
local host = dofile(workshop .. "/host.lua")(repo)
local ask = dofile(workshop .. "/ask.lua")
local manager = dofile(NEFOR_CONFIG_DIR .. "/run.lua")
local prompt = table.concat(nefor.runtime.argv, " ")
local provider = os.getenv("MANAGER_PROVIDER") or "mock"
local model = provider ~= "mock" and require("provider")(repo .. "/plugins", provider,
  assert(os.getenv("MANAGER_MODEL"), "Set MANAGER_MODEL"))
local messages = {}

local function turn(line)
  if not line or line == "" then return nefor.engine.exit(0) end
  manager.run(host, { prompt = line, model = model, messages = messages }, function(answer, err)
    print(answer or err)
    if prompt ~= "" then return nefor.engine.exit(err and 1 or 0) end
    io.write("Last Laugh> ")
    io.stdout:flush()
    ask(turn)
  end)
end

if prompt ~= "" then return turn(prompt) end
io.write("Last Laugh (repair / diary, blank to leave)> ")
io.stdout:flush()
ask(turn)
