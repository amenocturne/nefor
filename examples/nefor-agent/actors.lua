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
--   a long result, when the    from the conversation to the chat (`agent.inspector`)
--     person looks at it
--
-- Three things are said about each actor: who it is (a name others use), what it may do
-- (settings, tools, prompts), and whom it tells when something is lost.

-- Those that others have to name.
local GATE, FILES, ACTIONS = "tool-gate", "basic-tools", "actions"

-- `root` is the config's folder. `packages` and `programs` are what is installed,
-- `settings` and `providers` what is chosen, and `launch` is what was asked for. Returns
-- the actors: `all` is the list, and the rest are the ones the start needs by name.
return function(root, packages, programs, settings, providers, launch)
  local agent = { all = {}, gate = GATE, files = FILES }
  local function add(...)
    for _, actor in ipairs({ ... }) do agent.all[#agent.all + 1] = actor end
  end
  local folder = nefor.engine.cwd()
  local err

  -- === The session ===

  -- An engine has one session; for another one, a new engine starts. A saved one is put on
  -- the bus again, and those that remember something read it there.
  local sessions = require("libs.sessions")
  agent.sessions, err = sessions.new { root = settings.sessions_folder, allow_empty_handoff = launch.channel ~= nil }
  if err then return nil, err end
  add(agent.sessions)
  agent.resume_id = launch.session_id and sessions.new_resume_id()

  -- === The lead ===

  -- What agents are told. Most of it is about writing workflows, so the prompt and the
  -- compiler look for modules in the same folders.
  local skills = require("skills")
  local skills_of_project
  skills_of_project, agent.find_project = skills.deferred_project_notice(settings.skills_folders, folder)
  local prompts
  prompts, err = require("runtime.prompts").new(root, packages, {
    context = function() return skills.context(settings.skills_folders, folder) end,
  })
  if err then return nil, err end
  agent.module_roots = prompts.module_roots
  local compiler_cache = { cache_dir = nefor.fs.data_root() .. "/mag/cache" }
  local snapshot = require("runtime.model_snapshot")(settings.compaction_policy)

  -- It starts the lead's graph, gives it the prompts, and knows which model the person has
  -- chosen.
  local loop
  loop, err = require("libs.agentic-loop").new {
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
      project_build = compiler_cache },
    -- The loop and the workflows need each other. The workflows come later.
    cancel_workflow_request = function(...) return agent.workflows.cancel_request(...) end,
    sessions_root = settings.sessions_folder,
    current_session_id = agent.sessions.current_id,
    resume_id = agent.resume_id,
  }
  if err then return nil, err end
  agent.loop = loop
  add(loop)
  function agent.selected_provider() return loop.model_snapshot().provider end

  -- === Tools ===

  local tools
  tools, err = require("runtime.tools").new {
    names = { gate = GATE, files = FILES, actions = ACTIONS },
    settings = settings, binaries = programs, classifier = packages.classifier.roots.bin .. "/da",
    folder = folder, projects_have_skills = skills_of_project ~= nil,
    capability_lost = loop.capability_lost,
    lost = function(program, message)
      -- First the lead's requests that wait for it. An interrupted workflow would complete
      -- them, although nobody knows what became of their work.
      loop.capability_lost(program, message)
      agent.workflows.interrupt_active_runs()
    end,
    reply_lost = function()
      agent.workflows.reconcile_mag_authority_loss(
        "A private tool reply could not reach MAG; accepted outcomes are unknown")
    end,
  }
  if err then return nil, err end
  agent.tools = tools
  add(table.unpack(tools.actors))

  -- Starting a workflow is a tool call like any other, but it is judged by what is in the
  -- workflow: every step that runs a program or makes a Git worktree. An agent in it is
  -- judged later, call by call.
  agent.workflows, err = require("libs.lead-workflow").new {
    tool_gate = GATE,
    agentic_loop = loop,
    agent_system = prompts.worker,
    compose_context = prompts.compose,
    resolve_model_snapshot = function() return snapshot(loop.model_snapshot()) end,
    decide_capability = tools.judge,
    dependency_module_roots = prompts.module_roots,
    project_build = compiler_cache,
    sessions_root = settings.sessions_folder,
    current_session_id = agent.sessions.current_id,
  }
  if err then return nil, err end
  add(agent.workflows)

  -- === Providers ===

  agent.providers, err = require("runtime.providers").actors(providers, {
    settings = settings, binaries = programs, root = root, lua_root = packages.nefor.roots.lua,
    tool_gate = GATE, selected_provider = agent.selected_provider, project_skills = skills_of_project,
  })
  if err then return nil, err end
  add(table.unpack(agent.providers))

  -- Now every tool is known (ChatGPT brings some to search the web). An agent whose toolset
  -- names one that doesn't exist would only find out when it calls it.
  local sources = { agent.workflows.source, table.unpack(tools.sources) }
  for _, provider in ipairs(agent.providers) do sources[#sources + 1] = provider.source end
  agent.tool_readiness, err = require("libs.tool").validate_toolsets(prompts.toolsets, sources)
  if err then return nil, err end

  -- === Graphs ===

  local settlements = require("libs.conversation-manager.settlement-ingress").new()
  agent.mag = require("nodes.mag_process")({
    programs["mag-plugin"],
    "--nodes", root .. "/nodes/declarations.json",
    "--tool-gate", GATE,
    "--file-tool-source", FILES,
    "--lua-root", packages.nefor.roots.lua,
    "--data-root=" .. nefor.fs.data_root(),
  }, settlements, tools.file_replies)
  add(agent.mag)
  add(table.unpack(require("nodes")(agent.mag, ACTIONS, require("nodes.turn.tools").registered(sources))))

  -- === Conversations ===

  agent.inspector = launch.frontend == "tui" and require("libs.conversation-manager.inspector-transport").new() or nil
  local conversations = require("libs.conversation-manager.runtime")
  agent.validate_saved = conversations.validate_import
  add(conversations.build {
    read_imported = launch.channel ~= nil or launch.session_id ~= nil,
    settlement_ingress = settlements, inspector_transport = agent.inspector,
  })
  return agent
end
