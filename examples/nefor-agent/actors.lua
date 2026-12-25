-- The actors of the agent, one after the other: what each is for, and what it is given.
--
-- An actor reads the bus, where every message goes, and says something there when it has
-- done its part. Nothing starts here; init.lua starts all of them together. In this order:
--
--   sessions        writes the bus to a file, and reads it back
--   loop            runs the lead, one prompt after the other
--   tools           files, instructions, your own; the gate; and what carries things out
--   workflows       the tools to write and run workflows
--   providers       the models
--   mag, nodes      the graphs, and the work of their nodes
--   conversations   what was said, for the providers and the chat
--
-- Some things are too long for the bus, where every actor would read them and the session
-- would save them. They go from one actor to another directly, and the bus gets a short
-- message in their place, so that the order of things stays the same:
--
--   a file that was read       from the file tools to `mag`, for the model that asked
--                              (`tools.file_replies`)
--   the result of a tool       from `mag` to the conversation (`settlements`)
--   what a model or an inbox   between `mag` and the actors of these nodes
--     is given, and answers    (nodes/private_firings.lua)
--
-- Three things are said about each actor: who it is (a name others use), what it may do
-- (settings, tools, prompts), and whom it tells when something is lost.

-- Those that others have to name.
local GATE, FILES, ACTIONS = "tool-gate", "basic-tools", "actions"

-- `root` is the config's folder. `packages` and `programs` are what is installed,
-- `settings` and `providers` what is chosen, and `launch` is what was asked for. Returns
-- the actors: `all` is the list, and the rest are the ones the start needs by name.
return function(root, packages, programs, settings, providers, launch, sessions)
  local agent = { all = {}, sessions = sessions, gate = GATE, files = FILES }
  local function add(...)
    for _, actor in ipairs({ ... }) do agent.all[#agent.all + 1] = actor end
  end
  local folder = nefor.engine.cwd()
  local err

  -- === The session ===

  -- An engine has one session; for another one, a new engine starts. Only actors that keep
  -- state read a saved session, before they get their first new message.
  add(agent.sessions)

  -- === The lead ===

  -- What agents are told. Most of it is about writing workflows, so the prompt and the
  -- compiler look for modules in the same folders.
  local skills = require("skills")
  local skills_of_project
  skills_of_project, agent.find_project = skills.deferred_project_notice(settings.skills_folders, folder)
  local prompts
  prompts, err = require("runtime.prompts").new(root, packages, {
    context = function() return skills.context(settings.skills_folders, folder) end,
  }, settings.limits)
  if err then return nil, err end
  agent.module_roots = prompts.module_roots
  local compiler_cache = { cache_dir = nefor.fs.data_root() .. "/mag/cache" }
  -- What the MAG programs know of the settings: they ask for these with `host_input`. When
  -- one changes, every program is compiled again, so only what they need is here.
  local program_inputs = {
    answer_corrections = settings.limits.answer_corrections,
    agents_compact = settings.compaction_policy.kind ~= "Disabled",
  }
  local snapshot = require("runtime.model_snapshot")(settings.compaction_policy)

  -- It starts the lead's graph, gives it the prompts, and knows which model the person has
  -- chosen.
  agent.loop, err = require("libs.agentic-loop").new {
    provider = settings.provider,
    model = settings.model,
    reasoning_effort = settings.reasoning_effort,
    -- What was asked for on the command line also wins over what a saved session had.
    resume_overrides = {
      provider = launch.model and settings.provider, model = launch.model, reasoning_effort = launch.effort,
    },
    resolve_model_snapshot = snapshot,
    login_message = "Sign in to the ChatGPT provider before retrying this request.",
    system = prompts.lead,
    compose_context = prompts.compose,
    lead_program = { source_dir = root, entry = "mag/lead.mag", module_roots = prompts.module_roots,
      inputs = program_inputs, project_build = compiler_cache },
    sessions_root = settings.sessions_folder,
    current_session_id = agent.sessions.current_id,
    saved_session = launch.session_id,
  }
  if err then return nil, err end
  add(agent.loop)

  -- === Tools ===

  local tools
  tools, err = require("runtime.tools").new {
    session_id = launch.session_id,
    names = { gate = GATE, files = FILES, actions = ACTIONS },
    settings = settings, binaries = programs, classifier = packages.da .. "/bin/da",
    folder = folder, projects_have_skills = skills_of_project ~= nil,
    folder_of = function(call) return agent.workflows.caller_folder(call) end,
  }
  if err then return nil, err end
  agent.tools = tools
  add(table.unpack(tools.actors))

  -- Starting a workflow is a tool call like any other, but it is judged by what is in the
  -- workflow: every step that runs a program. An agent in it is judged later, call by call.
  agent.workflows, err = require("libs.lead-workflow").new {
    tool_gate = GATE,
    resolve_model_snapshot = snapshot,
    decide_capability = tools.judge,
    max_result_bytes = settings.limits.result_bytes,
    dependency_module_roots = prompts.module_roots,
    inputs = program_inputs,
    project_build = compiler_cache,
    sessions_root = settings.sessions_folder,
    current_session_id = agent.sessions.current_id,
  }
  if err then return nil, err end
  add(agent.workflows)

  -- === Providers ===

  agent.providers, err = require("runtime.providers").actors(providers, {
    settings = settings, binaries = programs, root = root, tool_gate = GATE,
    project_skills = skills_of_project,
  })
  if err then return nil, err end
  add(table.unpack(agent.providers))

  -- Now every tool is known (ChatGPT brings some to search the web). An agent whose toolset
  -- names one that doesn't exist would only find out when it calls it. And with a wrong
  -- name for the tool that starts workflows, no agent would get the results of its own.
  local sources = { agent.workflows.source, table.unpack(tools.sources) }
  for _, provider in ipairs(agent.providers) do
    if provider.tools then
      add(provider.tools)
      sources[#sources + 1] = provider.tools.source
    end
  end
  agent.tool_readiness, err = require("libs.tool").validate_toolsets(prompts.toolsets, sources, prompts.workflow_tool)
  if err then return nil, err end

  -- === Graphs ===

  local settlements = require("libs.conversation-manager.settlement-ingress").new()
  agent.mag = require("nodes.mag_process")({
    programs["mag-plugin"],
    "--nodes", root .. "/nodes/declarations.json",
    "--tool-gate", GATE,
    "--file-tool-source", FILES,
  }, settlements, tools.file_replies)
  add(agent.mag)
  add(table.unpack(require("nodes")(agent.mag, {
    actions = ACTIONS,
    limits = settings.limits,
    compaction_policy = settings.compaction_policy,
    registered_tools = require("nodes.turn.tools").registered(sources),
    agent_folder = agent.workflows.agent_folder,
    -- What an agent hears of a project when it begins to work there.
    project_notice = skills_of_project or function() end,
    model_settings = snapshot,
    -- It also wins over what a saved session had.
    chosen_at_start = {
      provider = launch.model and settings.provider, model = launch.model, reasoning_effort = launch.effort,
    },
    -- What the model of an agent is told first, for the `config` of its llm node. Without a
    -- role of runtime/prompts.lua that is what the graph says.
    system_prompt = function(config, run_id, node_id)
      if config.role.constructor == "None" then return config.system end
      local writes_workflows = false
      for _, name in ipairs(config.tools) do
        writes_workflows = writes_workflows or agent.workflows.source.get(name) ~= nil
      end
      if not writes_workflows then return prompts.of_role(config.role.value, config.system) end
      local mag_folder, problem = agent.workflows.agent_folder(run_id, node_id)
      if not mag_folder then return nil, problem end
      return prompts.of_role(config.role.value, config.system, mag_folder)
    end,
  })))

  -- === Conversations ===

  local conversations = require("libs.conversation-manager.runtime")
  agent.validate_saved = conversations.validate_import
  agent.manager = conversations.build { session_id = launch.session_id, settlement_ingress = settlements }
  add(agent.manager)
  return agent
end
