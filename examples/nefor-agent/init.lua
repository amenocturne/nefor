-- How to build an agent with Nefor
--
-- A person types in the terminal, or a script runs `nefor exec`. What they say goes to
-- the lead: a graph in MAG (mag/lead.mag) that runs for the whole session inside the
-- `mag` process. Each round, the lead asks the chosen provider for an answer. The tool
-- calls in it go to the gate, which decides about each one under the permission mode,
-- asks the person when the mode says so, and passes on what is allowed. The results go
-- back to the lead for the next round. An answer without tool calls ends the turn.
--
--   terminal or exec ──prompt──> lead (mag) <──────> provider
--                                 │      ^
--                      tool calls │      │ results
--                                 v      │
--                                  gate ──> basic-tools      files
--                                       ──> read-only-tools  instruction files
--                                       ──> own-tools        skills, and tools of your own
--                                       ──> lead-workflow    workflows
--
-- A workflow is another graph, with agents and programs as its nodes. The lead writes
-- one when the work is more than it should do itself, and `mag` runs it too.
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
--   mag/        the lead's graph, and what workflows can import
--   runtime/    the parts that are too long for this file and actors.lua:
--
--     launch_arguments.lua, settings.lua, packages.lua    what this start needs, checked
--     prompts.lua, tools.lua, providers.lua               made for actors.lua
--     model_snapshot.lua    which models a workflow can use
--     write_folders.lua     where files may be written
--     process_loss.lua, shutdown.lua    what happens when a program stops, and how to quit

local ROOT = NEFOR_CONFIG_DIR
local launch_arguments = dofile(ROOT .. "/runtime/launch_arguments.lua")
local stop = launch_arguments.stop -- says what is wrong and ends the engine

-- === What is installed ===

local compatible_engine = "0.4.0"
if nefor.engine.release_version ~= compatible_engine then
  return stop { code = "engine_version", message = ("This example needs engine %s; running %s. Build and run the example from this checkout.")
    :format(compatible_engine, nefor.engine.version()) }
end

local argv, channel, argv_err = launch_arguments.split(nefor.runtime.argv)
if argv_err then return stop(argv_err) end

-- First the libraries, and `da`, which knows what a shell command does. nefor-pm installs
-- them, so that nobody who tries the example has to look for matching copies. A checkout
-- named here is used instead of the pinned nefor.
local checkouts = { nefor = os.getenv("NEFOR_DEV_DIR"), mag = os.getenv("NEFOR_TEST_MAG_DIR") }
local only_install = argv[1] == "--prepare-packages"
local packages, packages_err = dofile(ROOT .. "/runtime/packages.lua")(ROOT, checkouts, only_install)
if packages_err then return stop(packages_err) end
if only_install then return nefor.engine.exit(0) end

-- === What is chosen ===

-- From config/settings.lua, the environment, config/local.lua and the command line. The
-- later ones win, and a mistake in any of them ends the start here.
local launch, launch_err = launch_arguments.read(argv, channel)
if launch_err then return stop(launch_err) end
local catalog = require("config.providers")
local settings, settings_err = require("runtime.settings").resolve(require("config.settings"), catalog, launch)
if settings_err then return stop(settings_err) end
local providers = require("runtime.providers")
local chosen_providers, chosen_err = providers.choose(catalog, settings)
if chosen_err then return stop(chosen_err) end

-- `--last` and `--picker` need to know what is in the folder of the sessions.
local saved_sessions = require("frontend.chat.session_picker").new(settings.sessions_folder)
local _, session_err = launch_arguments.choose_session(launch, saved_sessions)
if session_err then return stop(session_err) end

-- Every program has to be there before anything starts.
local programs, programs_err = packages.programs {
  "tool-gate", "basic-tools", "git-worktree", "mag-plugin", table.unpack(providers.binaries(chosen_providers)),
}
if programs_err then return stop(programs_err) end

-- === The session ===

-- Read the file before building the actors. They get its rows only after the recorder
-- has checked that it can append to the same file.
local sessions, recorder_err = require("libs.sessions").new {
  root = settings.sessions_folder, allow_empty_handoff = launch.channel ~= nil,
}
if recorder_err then return stop(recorder_err) end
local function open_saved()
  if launch.session_id then
    return sessions.open_saved(launch.session_id, require("libs.conversation-manager.runtime").validate_import)
  end
end
local saved, problem = open_saved()

-- === Who does it ===

local agent, agent_err = require("actors")(ROOT, packages, programs, settings, chosen_providers, launch, sessions)
if agent_err then
  if saved then saved.discard() end
  return stop(agent_err)
end
local tools, mag = agent.tools, agent.mag

-- The lead and the workflows stop first, then the graphs, then every other program.
local shutdown = require("runtime.shutdown").new(mag.name, function()
  require("core.envelope").emit_as("example-agent", nil, require("nefor.chat_protocol").interrupt_all {})
end, sessions.finish_after_flush)

local function fail(message)
  io.stderr:write("nefor: " .. message:gsub("%c", " ") .. "\n")
  io.stderr:flush()
  shutdown.stop(1)
end

-- A project can have instructions and skills of its own. Git knows where it begins, and
-- the first prompt waits until that is known.
local instructions = agent.find_project and require("frontend.instruction_startup").new {
  peer = tools.git.name, prepare = agent.find_project, resolve = tools.gate.resolve_instruction_scope,
  timeout_ms = launch.frontend == "tui" and settings.startup_timeout_ms or nil,
  failed = fail,
} or nil

local frontend = require("frontend.startup").prepare {
  agent = agent, settings = settings, launch = launch, saved_sessions = saved_sessions,
  instructions = instructions, shutdown = shutdown, fail = fail,
}

-- === Starting ===

local actor = require("core.actor")
local report_loss = require("runtime.process_loss") {
  tools = tools, providers = agent.providers, mag = mag, instructions = instructions,
}

-- Only a clean exit after our own EOF is expected. Without the gate or the file tools
-- the chat can go on. `nefor exec` fails what it was asked and ends by itself.
local function exited(name, code)
  if code ~= 0 or not shutdown.input_closed(name) then
    report_loss(name, code, shutdown.stopping())
  end
  shutdown.exited(name)
  if shutdown.stopping() then return end
  if frontend.process_exit then return frontend.process_exit(name) end
  if name ~= tools.files.name and name ~= tools.gate.name then
    shutdown.stop(code == 0 and 0 or 1)
  end
end

-- What the programs write on the side, warnings and the like, goes to a file and never to
-- the terminal.
local log_folder = nefor.fs.data_root() .. "/logs"
nefor.fs.mkdir_p(log_folder)
local program_log, log_err = io.open(log_folder .. "/programs.log", "a")
if not program_log then return stop { code = "program_log", message = log_err } end
program_log:setvbuf("line")

-- First everybody listens, and then something is said. So nobody misses the beginning,
-- and it doesn't matter in which order they start.
frontend.listen()
if instructions then instructions.listen() end
actor.install(saved and saved.rows)
for _, each in ipairs(agent.all) do
  if each.command then
    each.on_stderr = function(line) program_log:write(each.name, ": ", line, "\n") end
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
if instructions then instructions.then_activate(open, saved and saved.discard) else open() end
