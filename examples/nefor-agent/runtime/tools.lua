-- The tools of the agents, and what stands between an agent and a tool.
--
-- An agent never runs a tool itself. Its call goes to the gate, which asks the tool what
-- it thinks of this call (safe, unsure or denied, with a reason) and applies the
-- permission mode: run it, ask the person, or refuse. Only what is allowed reaches the
-- actor that does it:
--
--   call ──> gate ──> basic-tools       files ───────────────> actions ──> a program
--                 ──> read-only-tools   instruction files         ^
--                 ──> own-tools         those of tools.lua        │
--                 ──> lead-workflow     workflows ──> their steps ┘
--
-- The actions actor does things without knowing who asked. A step of a workflow, such as
-- a shell script, goes there directly: the workflow was approved as a whole, with
-- `judge` below.
--
-- To add a tool of your own, see tools.lua.
local compositor = require("libs.compositors.tools")
local tool = require("libs.tool")

local M = {}

-- What running a command means. `da`, a classifier that knows shell commands, answers
-- with the flags of config/classifier.lua.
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
local function step_judge(settings, commands)
  local judges = require("libs.git-worktree").review {
    decide_create = settings.create_worktree, decide_open = settings.open_worktree,
  }
  judges["shell.script"] = function(approval_policy, args) return commands.classify_command(approval_policy, args.script) end
  judges["process.exec"] = function(approval_policy, args) return commands.classify_argv(approval_policy, args.argv) end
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
  local actors, gate = {}, nil
  local protocol = require("nefor.agentic_loop_protocol")
  local emit = require("core.envelope").emit_as

  local commands, commands_err = command_judge(settings, opts.classifier)
  if not commands then return nil, commands_err end
  actors[#actors + 1] = commands

  -- Before something is done in a folder, its agent gets the instruction files and the
  -- skills there. The gate knows them.
  local function announce_folder(request, go_on) gate.announce_folders(request, go_on) end

  local actions = require("libs.actions.actor").new {
    name = names.actions,
    before_dispatch = announce_folder,
    on_loss = function(program, message)
      -- Without the file tools the lead can go on: every call that waited for them has an
      -- error by now, and so will the next ones.
      if program == names.files then return end
      -- Fail the requests before stopping their workflows: what they did is unknown.
      emit(names.actions, nil, protocol.capability_lost { authority = program, message = message, interrupt_workflows = true })
    end,
  }
  actors[#actors + 1] = actions

  local git = compositor.git_worktree_actor_spec { binary = opts.binaries["git-worktree"], actions = actions }
  actors[#actors + 1] = git

  -- What was read doesn't go over the bus (actors.lua). The session keeps what the model
  -- could see of it.
  local file_replies = require("libs.private-bodies").new()
  local files = compositor.basic_actor_spec {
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
    gate = names.gate, instruction_cwd = folder, instruction_actions = names.actions,
    most_instruction_files = settings.limits.instruction_files,
    include = { "discover_instruction_files" },
  }
  actors[#actors + 1] = instructions

  local own = tool.actor { gate = names.gate, source = tool.source {
    name = "own-tools", tools = require("tools")(settings, settings.limits.result_bytes),
  } }
  actors[#actors + 1] = own

  local in_cwd = { folders = { { from = "cwd", arg = "cwd" } } }
  gate = require("libs.compositors.gate").new(names.gate,
    { opts.binaries["tool-gate"], "--file-tool-source", names.files }, {
      session_id = opts.session_id,
      cwd = folder,
      limits = settings.limits,
      actions = names.actions,
      publish_action_scope = opts.projects_have_skills,
      -- The folder a command works in is the one it names.
      action_contexts = { { name = "shell.script", context = in_cwd }, { name = "process.exec", context = in_cwd } },
    })
  actors[#actors + 1] = gate

  return {
    actors = actors, actions = actions, files = files, git = git, gate = gate,
    file_replies = file_replies,
    -- Where the tools are from. The workflow tools and those of some providers come to these.
    sources = { files.source, instructions.source, own.source },
    judge = step_judge(settings, commands),
  }
end

return M
