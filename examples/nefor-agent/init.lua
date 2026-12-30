-- How to build an agent with Nefor
--
-- Nefor runs programs and carries messages between them. Here we use Lua to build
-- a coding agent you can talk to in the terminal or from a script. The agent you
-- talk to is the lead. Its graph (mag/lead.mag) runs for the whole session.
--
-- From the root of the nefor checkout, run `just run-example nefor-agent` and type
-- `read readme` to ask the mock model about the README.md there. Enter in the chat
-- (frontend/chat/commands.lua) and `nefor exec` (frontend/exec.lua) put the same
-- message on the bus, chat.input.submit. The user node picks it up.
--
--   user ──Nudge──> nudges ──> compact ──> llm <──> provider
--                     ^                     │
--                     └── Results ── tools <┘ ToolCalls
--
-- Follow the graph in nodes/ up to llm.lua. It asks a provider (runtime/provider_actor.lua)
-- for a reply. In mock-provider/init.lua, `respond` asks for read_file. Follow the call
-- from nodes/tools.lua to runtime/tools.lua for approval and execution. The result goes
-- back to the same llm node, so the model sees the file in the conversation where it
-- asked for it. Now `after_tool` answers with a snippet.
-- The chat shows the reply as the provider sends it (frontend/routes.lua).
--
-- Try `summarize octopuses and lighthouses` next. This time the model writes another
-- graph with mag-write-file (MAG_PROGRAM in the mock) and starts it with mag-apply.
-- The same `mag` process runs both graphs. See nodes/init.lua for how the workers answer.
--
-- All of this Lua runs inside nefor, in what its messages call the executor: it runs one
-- function at a time, for each message. The programs, such as `mag` and the gate, are
-- processes of their own.
--
-- This file says what is chosen, has the actors made, and starts them. To change what the
-- agent uses, begin with config/settings.lua, which lists every place. The rest:
--
--   actors.lua  who does what: the actors, and how they are connected
--   nodes/      who does the work of a graph's nodes (the map is in nodes/init.lua)
--   frontend/   the chat, and `nefor exec` (the map is in frontend/startup.lua)
--   tools.lua   the config's own tools, and yours
--   skills.lua  where skills are found, and what agents hear of them
--   self_compact.lua  the tool with which an agent shortens its conversation
--   mag/        the lead's graph, and what workflows can import
--   runtime/    the parts that are too long for this file and actors.lua:
--
--     launch_arguments.lua, settings.lua, packages.lua, programs.lua
--                           what this start needs, checked
--     lead.lua              when the lead's graph starts
--     prompts.lua           how the role, instructions and skills fit together
--     tools.lua             who decides about a call and who carries it out
--     providers.lua         which model clients to start
--     provider_actor.lua, provider_accounts.lua          conversations and usage
--     gate.lua              what to tell the agent about a folder before a tool runs
--     files/                how the agent offers the basic-tools plugin to a model
--     model_snapshot.lua    which models a workflow can use
--     write_folders.lua     where files may be written
--     process_loss.lua, program_output.lua, shutdown.lua
--                           what happens when a program stops, and how to quit

local ROOT = NEFOR_CONFIG_DIR
local launch_arguments = dofile(ROOT .. "/runtime/launch_arguments.lua")
local stop = launch_arguments.stop -- says what is wrong and ends the engine

-- === What is installed ===

local argv, channel, argv_err = launch_arguments.split(nefor.runtime.argv)
if argv_err then return stop(argv_err) end

-- config/packages.lua gives nefor-pm the folders to put on Lua's search path. For example,
-- `require("tool-gate")` finds the client in plugins/tool-gate. Its program comes with
-- nefor (runtime/programs.lua). The command classifier `da` has its own download.
-- A checkout named here is used instead of a download.
local checkouts = { nefor = os.getenv("NEFOR_DEV_DIR") }
local installed, packages = pcall(dofile(ROOT .. "/runtime/packages.lua"), checkouts)
if not installed then return stop { code = "packages", message = packages } end
if argv[1] == "--prepare-packages" then return nefor.engine.exit(0) end

-- Installing may wait for a program. From here on nothing can, so no actor ever does.
nefor.engine.refuse_sync_processes()

-- === What is chosen ===

-- From config/settings.lua, the environment, config/local.lua and the command line. The
-- later ones win, and a mistake in any of them ends the start here.
local launch, launch_err = launch_arguments.read(argv, channel)
if not launch then return stop(launch_err) end
-- The terminal can ask before a tool runs. In exec, auto refuses uncertain calls.
launch.mode = launch.mode or (launch.frontend == "exec" and "auto" or "safe")
local catalog = require("config.providers")
local settings, settings_err = require("runtime.settings").resolve(require("config.settings"), catalog, launch)
if not settings then return stop(settings_err) end
local providers = require("runtime.providers")
local chosen_providers, chosen_err = providers.choose(catalog, settings)
if chosen_err then return stop(chosen_err) end

-- `--last` and `--picker` need to know what is in the folder of the sessions.
local saved_sessions = require("frontend.chat.session_picker").new(settings.sessions_folder)
local _, session_err = launch_arguments.choose_session(launch, saved_sessions)
if session_err then return stop(session_err) end

-- Every program has to be there before anything starts.
local programs, programs_err = require("runtime.programs") {
  "tool-gate", "basic-tools", "mag-plugin", table.unpack(providers.binaries(chosen_providers)),
}
if programs_err then return stop(programs_err) end

-- === The session ===

-- Read the file before building the actors. They get its rows only after the recorder
-- has checked that it can append to the same file.
local sessions, recorder_err = require("libs.sessions").new {
  root = settings.sessions_folder, allow_empty_handoff = launch.channel ~= nil,
}
if not sessions then return stop(recorder_err) end
local function open_saved()
  if launch.session_id then
    return sessions.open_saved(launch.session_id, require("frontend.saved_session").check)
  end
end
local saved, problem = open_saved()

-- === Who does it ===

local agent, agent_err = require("actors")(ROOT, packages, programs, settings, chosen_providers, launch, sessions)
if not agent then
  if saved then saved.discard() end
  return stop(agent_err)
end
local tools, mag = agent.tools, agent.mag

-- The lead and the workflows stop first, then the graphs, then every other program.
local shutdown = require("runtime.shutdown").new(mag.name, function()
  require("core.envelope").emit_as("example-agent", nil, require("nefor.chat_protocol").interrupt_all {})
end, sessions.finish_after_flush)

local frontend = require("frontend.startup").prepare {
  agent = agent, settings = settings, launch = launch, saved_sessions = saved_sessions,
  shutdown = shutdown,
}

-- === Starting ===

local actor = require("core.actor")
local report_loss = require("runtime.process_loss") { tools = tools, mag = mag }
local output, output_err = require("runtime.program_output").open(nefor.fs.data_root() .. "/logs")
if not output then return stop(output_err) end

-- Only a clean exit after our own EOF is expected. Without the gate or the file tools
-- the chat can go on. Without any other program it can't, and says why. `nefor exec` fails
-- what it was asked and ends by itself.
local function exited(name, code)
  local reason = output.why(name, code)
  if code ~= 0 or not shutdown.input_closed(name) then
    report_loss(name, reason, shutdown.stopping())
  end
  shutdown.exited(name)
  if shutdown.stopping() or frontend.process_exit(name, reason) then return end
  if name ~= tools.files.name and name ~= tools.gate.name then frontend.fail(reason) end
end

-- First everybody listens, and then something is said. So nobody misses the beginning,
-- and it doesn't matter in which order they start.
frontend.listen()
actor.install(saved and saved.rows)
for _, each in ipairs(agent.all) do
  if each.command or each.connect then -- it runs a program itself, or through a plugin
    each.on_stderr = function(line) output.write(each.name, line) end
    each.on_exit = function(code) exited(each.name, code) end
  end
  actor.spawn(each)
  if each.child then shutdown.started(each.name, each.child) end
end
if saved then
  frontend.prepare_import(saved.rows, launch.session_id)
end

local function open()
  if shutdown.stopping() then return end
  local session_id
  if problem then
    sessions.refuse(launch.session_id, frontend.request_id, problem)
  elseif saved then
    session_id = saved.activate(frontend.request_id)
  else
    session_id = sessions.init(frontend.request_id)
  end
  frontend.admit_first_input(session_id)
end
if not agent.find_project then return open() end

-- A project can have skills of its own. Git knows where it begins, and the first prompt waits
-- until that is known.
agent.find_project(tools.gate.resolve_scope, function(found, err)
  if found then return open() end
  if saved then saved.discard() end
  frontend.fail("Instruction scope startup failed: " .. err.message)
end)
