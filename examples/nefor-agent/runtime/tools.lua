-- The tools of the agents, and what stands between an agent and a tool.
--
-- Follow read_file from nodes/tools.lua. MAG asks the gate, and the gate asks the
-- source of the tool to judge the call. In runtime/files/tools.lua a read is safe,
-- so the gate tells MAG it can go ahead (runtime/files/init.lua).
--
-- For tools other than file calls, the gate asks the source to run the approved call.
-- Some examples:
--
--   read-only-tools    discover_instruction_files
--   own-tools          skill and the other tools in tools.lua
--   lead-workflow      mag-apply and the other workflow tools (actors.lua)
--
-- A shell script in a workflow goes straight to actions. The gate already decided
-- about the whole workflow when it got mag-apply, using step_judge below.
local file_tools = require("runtime.files")
local tool = require("libs.tool")

local M = {}

-- What running a command means. `da`, a classifier that knows shell commands, answers
-- with the flags of config/classifier.lua. The same actor relays the gate's questions
-- to the chat, even for calls that have nothing to do with commands (runtime/gate.lua).
local function command_judge(settings, classifier)
  return require("libs.tool-validator").build {
    classifier = classifier,
    classifier_args = require("config.classifier"),
    command_fastpaths = {}, -- config/classifier.lua says it all
    submit = require("libs.tool-validator.local-process").submit(nefor.spawn, nefor.process.after, settings.limits.classifier_ms),
  }
end

-- What a step of a workflow means, by its action. Other nodes of a workflow do nothing
-- that needs a question; what an agent does is judged call by call.
local function step_judge(commands)
  local judges = {
    ["shell.script"] = function(approval_policy, args) return commands.classify_command(approval_policy, args.script) end,
    ["process.exec"] = function(approval_policy, args) return commands.classify_argv(approval_policy, args.argv) end,
  }
  return function(action, approval_policy, args) return judges[action](approval_policy, args) end
end

-- `opts`:
--
--   names, settings       the names of the actors, and config/settings.lua
--   binaries, classifier  the paths of the programs
--   folder                where nefor was started
--   projects_have_skills  the gate then says in which project an agent works
--   folder_of(call)       the folder of the agent that makes this call
function M.new(opts)
  local names, settings, folder = opts.names, opts.settings, opts.folder
  local actors = {}
  local gate

  local commands, commands_err = command_judge(settings, opts.classifier)
  if not commands then return nil, commands_err end
  actors[#actors + 1] = commands

  -- Before something is done in a folder, its agent gets the instruction files and the
  -- skills there. The gate knows them.
  local function announce_folder(request, go_on) gate.announce_folders(request, go_on) end

  local actions = require("libs.actions.actor").new { name = names.actions, before_dispatch = announce_folder }
  actors[#actors + 1] = actions

  -- What was read doesn't go over the bus (actors.lua). The session keeps what the model
  -- could see of it.
  local file_replies = require("libs.private-bodies").new()
  local files = file_tools {
    binary = opts.binaries["basic-tools"],
    actions = actions,
    gate = names.gate,
    limits = settings.limits,
    prepared_writes = require("runtime.write_folders").new(folder, settings.write_folders, opts.folder_of),
    before_dispatch = announce_folder,
    file_replies = file_replies,
  }
  actors[#actors + 1] = files

  -- It finds the instruction files of a folder.
  local instructions = require("libs.read-only-tools").build {
    gate = names.gate, instruction_cwd = folder,
    most_instruction_files = settings.limits.instruction_files,
    instruction_levels = settings.limits.instruction_levels,
    include = { "discover_instruction_files" },
  }
  actors[#actors + 1] = instructions

  local own = tool.actor { gate = names.gate, source = tool.source {
    name = "own-tools", tools = require("tools")(settings, settings.limits.result_bytes),
  } }
  actors[#actors + 1] = own

  local in_cwd = { folders = { { from = "cwd", arg = "cwd" } } }
  gate = require("runtime.gate").new(names.gate, opts.binaries["tool-gate"], {
    file_tool_source = names.files,
    session_id = opts.session_id,
    cwd = folder,
    limits = settings.limits,
    publish_action_scope = opts.projects_have_skills,
    -- The folder a command works in is the one it names.
    action_contexts = { { name = "shell.script", context = in_cwd }, { name = "process.exec", context = in_cwd } },
  })
  actors[#actors + 1] = gate

  return {
    actors = actors, actions = actions, files = files, gate = gate,
    file_replies = file_replies,
    -- Where the tools are from. The workflow tools and those of some providers come to these.
    sources = { files.source, instructions.source, own.source },
    judge = step_judge(commands),
  }
end

return M
