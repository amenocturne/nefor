-- How to build an agent with Nefor
--
-- A person types into the TUI, or sends prompts and controls to exec. The
-- prompt goes to the lead: a MAG graph (agentic-loop/lead.mag) that runs for
-- the whole session inside the `mag` process. Each round, the lead asks the
-- selected provider for a reply. Tool calls in the reply go to the tool gate,
-- which judges each call under the permission mode, asks the person when the
-- mode says to, and passes what is allowed to the actor that carries it out.
-- The results go back to the lead for its next round, and a reply without
-- tool calls ends the turn.
--
--   TUI or CLI --prompt--> lead graph (mag) <--------> provider
--                              |      ^
--                   tool calls |      | results
--                              v      |
--                            tool gate --> basic-tools      files
--                                      --> read-only-tools  instructions, skills
--                                      --> lead-workflow    MAG workflows
--
-- MAG runs the workflows the lead starts as well as the lead graph itself.
-- We review a workflow before starting it; the work it declares tells us
-- what that review needs to check.
--
-- This file puts the pieces together. Jump to the constructor of a piece to
-- see what it does; the explanations here are about why we need it.

local EXAMPLE_ROOT = NEFOR_CONFIG_DIR or "."
local launch_arguments = dofile(EXAMPLE_ROOT .. "/runtime/launch-arguments.lua")
local stop_startup = launch_arguments.stop_startup
local launch, launch_err = launch_arguments.unpack(nefor.runtime.argv)
if launch_err then return stop_startup(launch_err) end
local prepare_packages = launch.prepare_packages

-- ============================================================================
-- Load dependencies
-- ============================================================================

local compatible_engine = "0.4.0"
if nefor.engine.release_version ~= compatible_engine then
  return stop_startup { code = "engine_version", message = ("This example needs engine %s; running %s. Build and run the example from this checkout.")
    :format(compatible_engine, nefor.engine.version()) }
end

local function env_value(name)
  local value = os.getenv(name)
  if value ~= "" then return value end
end

local settings = {
  -- NEFOR_DEV_DIR uses a local nefor checkout instead of the remote pinned in
  -- config/packages.lua. Other packages stay pinned.
  package_checkouts = { nefor = env_value("NEFOR_DEV_DIR"), mag = env_value("NEFOR_TEST_MAG_DIR") },
}

-- First we initialize nefor-pm, nefor's package manager, and let it install
-- the libraries and the command classifier, rather than asking everyone who
-- tries the example to find matching copies.
local packages, package_err = dofile(EXAMPLE_ROOT .. "/runtime/bootstrap.lua")(EXAMPLE_ROOT,
  settings.package_checkouts, prepare_packages)
if package_err then return stop_startup(package_err) end
if packages.prepared then return nefor.engine.exit(0) end
local runtime, classifier = packages.runtime, packages.classifier

local startup_args = require("libs.startup")
local startup, parse_err = startup_args.parse(launch.argv, launch_arguments.value_flags)
if parse_err then return stop_startup(parse_err) end
local private_channel = launch.channel
local replacement_request_id, wrapper_err = launch_arguments.replacement_request_id(startup.frontend, private_channel)
if wrapper_err then return stop_startup(wrapper_err) end

-- ============================================================================
-- Choose what runs
-- ============================================================================

local limits = dofile(EXAMPLE_ROOT .. "/config/limits.lua")
settings.startup_timeout_ms = tonumber(os.getenv("NEFOR_STARTUP_TIMEOUT_MS")) or limits.startup_timeout_ms
settings.sessions_root = env_value("NEFOR_SESSIONS_DIR") or (nefor.fs.data_root() .. "/sessions")
-- config/local.lua can replace this list. Relative folders are looked up in
-- each project the agent works in.
settings.skills_folders = { ".claude/skills", ".codex/skills", ".nefor/skills" }
settings.lead_entry = "agentic-loop/lead.mag"

-- Approval choices for commands, file writes and Git worktrees. What each
-- choice means under the current permission mode is the gate's call.
local approval_settings = {
  -- Commands no classifier is asked about; none here.
  command_fastpaths = {},
  -- Writes are allowed in the working directory and in these folders,
  -- compared after resolving links (runtime/write-folders.lua).
  additional_write_folders = {},
  -- Both worktree operations ask the person, in modes that ask.
  worktree = {
    decide_create = { "unsure", "it creates a Git worktree and a branch" },
    decide_open = { "unsure", "it opens a Git worktree outside the session" },
  },
  -- A command is judged in the folder its action names as `cwd`.
  command_context = { folders = { { from = "cwd", arg = "cwd" } } },
}

-- The stock model defaults, overridden by config/local.lua and the environment.
local defaults = require("config.defaults")
local cfg, config_err = require("runtime.preferences").resolve(defaults)
if config_err then return stop_startup(config_err) end
-- --last and both session pickers look in the folder the journal writes.
local saved_sessions = require("frontend.chat.sessions").new(settings.sessions_root)
local _, session_err = launch_arguments.resolve_session(startup, saved_sessions)
if session_err then return stop_startup(session_err) end
cfg.initial_popup = startup.popup
cfg.default_provider = startup.provider or cfg.default_provider
cfg.default_model = startup.model or cfg.default_model
cfg.default_reasoning_effort = startup.effort or cfg.default_reasoning_effort
-- The example's providers do no automatic compaction.
settings.compaction_policy = { kind = "Disabled" }
settings.login_message = "Sign in to the ChatGPT provider before retrying this request."

local provider_catalog = require("config.provider-catalog")

-- A stock live provider starts only when it is the default, enabled in
-- config/local.lua, or enabled by its environment variable.
local function provider_opted_in(name, env_name)
  local v = os.getenv(env_name)
  return cfg.default_provider == name or cfg.local_options[name]
    or v == "1" or v == "true" or v == "TRUE" or v == "yes" or v == "YES"
end

local providers, provider_err = provider_catalog.resolve {
  opted_in = provider_opted_in,
  getenv = os.getenv,
  usage_ids = defaults.usage_ids,
  extra_providers = cfg.extra_providers,
}
if provider_err then return stop_startup(provider_err) end
if startup.provider then
  local known = false
  for _, descriptor in ipairs(providers) do
    if descriptor.options.name == startup.provider then known = true end
  end
  if not known then return stop_startup { code = "unknown_provider", message = startup.provider } end
end

-- The names the actors share. Tool sources register with the gate, MAG and
-- the providers send tool calls to it; basic-tools is the file source the
-- gate and MAG route file calls to; actions carries out workflow actions.
local TOOL_GATE = "tool-gate"
local FILE_SOURCE = "basic-tools"
local ACTIONS = "actions"

-- Find every binary before building actors, including each enabled provider.
local required = { "tool-gate", "basic-tools", "git-worktree", "mag-plugin" }
for _, descriptor in ipairs(providers) do
  required[#required + 1] = descriptor.wire.binary
end
local executables, executables_err = packages.executables(required)
if executables_err then return stop_startup(executables_err) end

-- ============================================================================
-- Build the actors
-- ============================================================================

-- The model and the enabled providers were resolved from this same choice.
local lead_provider = cfg.default_provider
local model_context = require("libs.model-context-policy")
local skills_folders = cfg.local_options.skills_folders or settings.skills_folders
local SHELL_CLASSIFIER = classifier.roots.bin .. "/da"
local classifier_args = require("config.classifier")
local instruction_cwd = nefor.engine.cwd()

local MAG_PROJECT_BUILD = { cache_dir = nefor.fs.data_root() .. "/mag/cache" }
local prompts_lib = require("runtime.prompts")
-- A missing authoring intro is a pre-session startup error.
local reasoner_intro = prompts_lib.fragment(EXAMPLE_ROOT, "reasoners")

local actor          = require("core.actor")

-- Save the conversation facts so providers can rebuild context on resume.
-- The full private tool reply is for this round; the recorded result is the
-- bounded text that can be reconstructed without reading an output file.
local sessions_factory = require("libs.sessions")
local conversation_manager = require("libs.conversation-manager.runtime")
local resuming = startup.session_id ~= nil
local tui_channel = startup.frontend == "tui" and private_channel or nil
-- The frontend imports even a new session's opening, so its screen comes from the
-- same rows as a resumed one.
local import_opening = private_channel ~= nil or resuming
local sessions, sessions_err = sessions_factory.new {
  root = settings.sessions_root,
  allow_empty_handoff = private_channel ~= nil,
}
local resume_id = startup.session_id and sessions_factory.new_resume_id()
if sessions_err then return stop_startup(sessions_err) end

-- Shared prompt context for the lead and workflow agents. The compiler and
-- the MAG authoring prompt use the same ordered module roots.
local NEFOR_MAG_ROOT = runtime.roots.mag
local mag_module_roots = {
  { name = "mag", path = packages.mag.path .. "/lib" },
  { name = "nefor-mag", path = NEFOR_MAG_ROOT .. "/lib" },
  { name = "config", path = EXAMPLE_ROOT .. "/mag/lib" },
}
-- The lead is built separately. Only authored workflows import round.
local lead_roots = {}
for i, root in ipairs(mag_module_roots) do lead_roots[i] = root.path end
mag_module_roots[#mag_module_roots + 1] = { name = "round", path = EXAMPLE_ROOT .. "/runtime/mag-round" }
local MAG_MODULE_ROOTS = {}
for i, root in ipairs(mag_module_roots) do MAG_MODULE_ROOTS[i] = root.path end

local read_only_tools = require("read-only-tools")
local project_skills, prepare_project_skills = read_only_tools.deferred_project_notice(skills_folders, instruction_cwd)
local prompts = prompts_lib.load(EXAMPLE_ROOT, model_context)
local mag_prompt = require("runtime.mag-prompt")
local catalog = require("config.mag-authoring") {
  mag = packages.mag.path,
  nefor = NEFOR_MAG_ROOT,
  example = EXAMPLE_ROOT,
}
local mag_authoring = {
  reasoner_intro = reasoner_intro,
  guides = catalog.guides,
  book_path = catalog.book_path,
  module_roots = mag_module_roots,
  public_modules = catalog.public_modules,
  toolsets = catalog.toolsets,
  trailing_sections = {
    "Nefor MAG Book: `" .. catalog.nefor_book_path .. "`",
    mag_prompt.working_directory(nefor.engine.cwd()),
  },
}

-- A malformed toolsets manifest raises; it stops startup like any other error.
local mag_ok, mag_docs, mag_docs_err = pcall(require("libs.mag-context").new, mag_authoring)
if not mag_ok then return stop_startup { code = "invalid_mag_context", message = tostring(mag_docs) } end
if mag_docs_err then return stop_startup(mag_docs_err) end

local compose_context = mag_prompt.with_skills(mag_docs, function()
  local here = nefor.engine.cwd()
  return here and read_only_tools.context(skills_folders, here) or ""
end)

-- What each agent's model runs with (runtime/model-snapshot.lua).
local model_snapshot = require("runtime.model-snapshot")(settings.compaction_policy)

-- Build the pieces now so the frontend and shutdown can use these same actor
-- specs. Attaching them to the bus is a separate step, below.
local actors = {}
local function include(spec)
  actors[#actors + 1] = spec
end
include(sessions)

-- agentic-loop: hosts the lead graph across turns. The graph declares the
-- lead's tool scope; each turn carries the selected model and the context the
-- conversation reader built.
local lead_workflow
local agentic_loop, loop_err = require("libs.agentic-loop").new {
  read_imported = import_opening,
  resume_id = resume_id,
  cancel_workflow_request = function(id, err) return lead_workflow.cancel_request(id, err) end,
  sessions_root = settings.sessions_root,
  current_session_id = sessions.current_id,
  resolve_model_snapshot = model_snapshot,
  tool_gate        = TOOL_GATE,
  private_read_source = FILE_SOURCE,
  provider         = lead_provider,
  login_message    = settings.login_message,
  resume_overrides = {
    provider = startup.model and lead_provider, model = startup.model, reasoning_effort = startup.effort,
  },
  model            = cfg.default_model,
  reasoning_effort = cfg.default_reasoning_effort,
  system           = prompts.lead,
  compose_context  = compose_context,
  lead_program = {
    project_build = MAG_PROJECT_BUILD,
    source_dir = EXAMPLE_ROOT,
    entry      = settings.lead_entry,
    module_roots = lead_roots,
  },
}
if loop_err then return stop_startup(loop_err) end
include(agentic_loop)

-- Tool calls and workflow actions
-- The sources define what each tool does; the gate decides whether it can
-- run using the caller's policy, the source's assessment and permission mode.
-- Workflow actions use the same command classifier for their review.
local tools = require("libs.compositors.tools")

-- tool-validator: what running a command means under each approval policy,
-- answered by `da` with that policy's flags (config/classifier.lua).
-- Workflow shell and process steps are decided from it. Each classification
-- is its own job, so cancelling one approval stops only that job.
local tool_validator_ok, tool_validator = pcall(require("libs.tool-validator").build, {
  classifier = SHELL_CLASSIFIER,
  classifier_args = classifier_args,
  command_fastpaths = approval_settings.command_fastpaths,
  submit = require("libs.tool-validator.local-process").submit(nefor.process, limits.classifier_timeout_ms),
})
if not tool_validator_ok then
  return stop_startup { code = "invalid_classifier_settings", message = tostring(tool_validator) }
end
include(tool_validator)

-- actions: carries out actions for workflows and tools, such as a shell
-- script or a Git worktree. When the process behind an action is lost, the
-- lead's request fails and running workflows are interrupted.
local observe_action_scope
local actions = require("libs.actions.actor").new {
  name = ACTIONS,
  settle_loss = function(peer) return peer == FILE_SOURCE end,
  before_dispatch = function(env, proceed) observe_action_scope(env, proceed) end,
  on_loss = function(peer, message)
    -- Mark the open requests before interrupting their workflows; otherwise
    -- a workflow terminal could complete a request whose outcome is unknown.
    agentic_loop.capability_lost(peer, message)
    lead_workflow.interrupt_active_runs()
  end,
}
include(actions)
local git_worktree_tools, git_worktree_err = tools.git_worktree_actor_spec {
  binary = executables["git-worktree"],
  actions = actions,
}
if git_worktree_err then return stop_startup(git_worktree_err) end
include(git_worktree_tools)

-- Give agents file access through the tool gate; only MAG sees the full read reply.
local private_results = require("runtime.private-results").new()
local private_tool_transport = private_results.file_reply { source = FILE_SOURCE }
local basic_tools, basic_tools_err = tools.basic_actor_spec {
  binary = executables["basic-tools"],
  actions = actions,
  gate = TOOL_GATE,
  on_capability_lost = agentic_loop.capability_lost,
  observe_file_dispatch = function(env, done) observe_action_scope(env, done) end,
  max_read_bytes = model_context.item_limit,
  prepared_writes = require("runtime.write-folders").new(nefor.engine.cwd(), approval_settings.additional_write_folders),
  private_file_result_transport = private_tool_transport,
  on_private_file_reply_lost = function()
    lead_workflow.reconcile_mag_authority_loss("A private tool reply could not reach MAG; accepted outcomes are unknown")
  end,
}
if basic_tools_err then return stop_startup(basic_tools_err) end
include(basic_tools)

-- lead-workflow: the MAG workflow tools. Starting a workflow is decided node
-- by node: a Git worktree step by approval_settings.worktree, and a shell or
-- process step by the command classifier.
local review = require("libs.git-worktree").review(approval_settings.worktree)
review["shell.script"] = function(policy, args) return tool_validator.classify_command(policy, args.script) end
review["process.exec"] = function(policy, args) return tool_validator.classify_argv(policy, args.argv) end
local workflow_err
lead_workflow, workflow_err = require("libs.lead-workflow").new {
  tool_gate = TOOL_GATE,
  sessions_root = settings.sessions_root,
  current_session_id = sessions.current_id,
  project_build = MAG_PROJECT_BUILD,
  dependency_module_roots = MAG_MODULE_ROOTS,
  compose_context = compose_context,
  agent_system = prompts.worker,
  agentic_loop = agentic_loop,
  resolve_model_snapshot = function() return model_snapshot(agentic_loop.model_snapshot()) end,
  decide_capability = function(operation, policy, args)
    return assert(review[operation], "No action review for " .. tostring(operation))(policy, args)
  end,
}
if workflow_err then return stop_startup(workflow_err) end
include(lead_workflow)

-- Let models discover instructions and skills without granting write access.
local read_only_tools_actor, read_only_tools_err = read_only_tools.build(skills_folders, TOOL_GATE, instruction_cwd,
  model_context.item_limit)
if read_only_tools_err then return stop_startup(read_only_tools_err) end
include(read_only_tools_actor)

-- Give the gate the file actor's name so it can route file calls to it.
local gate_spec, gate_err = tools.gate_spec(TOOL_GATE, {
  executables["tool-gate"],
  "--file-tool-source", basic_tools.name,
}, {
  instruction_cwd = instruction_cwd,
  instruction_actions = ACTIONS,
  publish_action_scope = project_skills ~= nil,
  action_contexts = {
    { name = "shell.script", context = approval_settings.command_context },
    { name = "process.exec", context = approval_settings.command_context },
  },
})
if gate_err then return stop_startup(gate_err) end
include(gate_spec)
observe_action_scope = gate_spec.observe_action_scope

-- The providers. Each follows the person's selection, keeps its own copy of
-- each conversation's history, and turns transport retries into notices.
local LUA_ROOT = runtime.roots.lua
local provider = require("libs.compositors.provider")
local provider_specs = {}
local provider_peers = {}
local function selected_provider()
  return agentic_loop.model_snapshot().provider
end
local provider_command = require("runtime.provider-command")
-- Which rows reach a provider process: the same rule as every other process
-- (runtime/delivery-route.lua), set below once every actor's name is known.
local delivers_to
for _, descriptor in ipairs(providers) do
  local wire, p = descriptor.wire, descriptor.options
  provider_peers[p.name] = true
  local command = provider_command[wire.kind](executables[wire.binary], p, { root = EXAMPLE_ROOT, lua_root = LUA_ROOT })
  local spec, err = provider.spawn_spec(p.name, command, {
    translator = require(wire.translator).translator,
    tool_gate = wire.sends_tools and TOOL_GATE or nil,
    static_token = p.static_token,
    selected_provider = selected_provider,
    conversations = require("libs.provider-history").new { import_opening = import_opening and resume_id },
    project_skill_notice = project_skills,
    request_additions = p.request_additions,
    usage = p.usage,
  })
  if err then return stop_startup(err) end
  spec = provider.json_lines(spec, function(env) return delivers_to(env, p.name, "step") end)
  provider_specs[#provider_specs + 1] = spec
  include(spec)
end

-- Both the lead and its workflows use the same MAG runtime, so the same
-- tool policy applies whether a call comes from the lead or another graph.
local settlement_ingress = private_results.settlement { item_limit = model_context.item_limit }
local inspector_transport = startup.frontend == "tui" and private_results.inspector()
-- runtime/mag-nodes.json lists the node types this config gives MAG. The
-- runtime adds the structural nodes it runs itself (sources, host ports,
-- workflow results), exports the whole registry to the compiler and
-- announces its contracts and approval rules to lead-workflow in mag.hello.
local config_root = EXAMPLE_ROOT:sub(1, 1) == "/" and EXAMPLE_ROOT or nefor.engine.cwd() .. "/" .. EXAMPLE_ROOT
local mag = require("runtime.mag-transport")({
  executables["mag-plugin"],
  "--nodes", config_root .. "/runtime/mag-nodes.json",
  "--tool-gate", TOOL_GATE,
  "--file-tool-source", basic_tools.name,
  "--lua-root", LUA_ROOT,
  "--data-root=" .. nefor.fs.data_root(),
}, {
  settlement_ingress = settlement_ingress, private_tool_transport = private_tool_transport,
})
include(mag)

-- The graph schedules these steps, but the config counts retries, passes
-- generation choices on, and asks actions to run commands and Git worktree
-- steps after the gate has approved the workflow.
local node_actor = require("runtime.mag-node")
include(node_actor(require("runtime.mag-retry")))
local nudges = require("runtime.mag-nudges")
include(mag.stock_node_actor(nudges, nil, nudges.accepts))
include(node_actor(require("runtime.mag-options")))
include(node_actor(require("runtime.mag-actions"), actions.name))
local projection = require("libs.model-context").new(model_context)
include(node_actor(require("runtime.mag-model"), projection))

-- Check the toolsets against the tools the sources actually define before
-- anything starts. A provider whose translator declares tools adds its own.
local sources = { basic_tools.source, read_only_tools_actor.source, lead_workflow.source }
for _, spec in ipairs(provider_specs) do
  if spec.source then sources[#sources + 1] = spec.source end
end
local tool_readiness, membership_err = require("libs.tool").validate_toolsets(mag_docs.selected_toolsets, sources)
if membership_err then return stop_startup(membership_err) end

-- Each round offers only the tools named by its graph, with the schemas
-- their sources advertise. The graph still sends calls through the gate.
local round_catalog = require("runtime.mag-catalog")(sources)
include(require("runtime.mag-provider-round")(node_actor, round_catalog, projection, mag.listen_private))
include(require("runtime.mag-stock-turn")(mag.stock_node_actor, {
  projection = projection, catalog = round_catalog, settlement_ingress = settlement_ingress, listen_private = mag.listen_private,
}))

-- conversation-manager: the conversation reader.
local conversation_manager_actor = conversation_manager.build({
  read_imported = import_opening,
  resume_id = resume_id,
  settlement_ingress = settlement_ingress,
  inspector_transport = inspector_transport,
})
include(conversation_manager_actor)

-- Stopping: the lead and workflows are cancelled first, then MAG's input is
-- closed so it settles with its dependencies still running, then the rest;
-- the engine exits once the journal has flushed (runtime/shutdown.lua).
local shutdown = require("runtime.shutdown").new {
  graph_host = mag.name,
  stop_actors = function(done)
    agentic_loop.cancel_all()
    lead_workflow.interrupt_active_runs()
    -- Let the bus carry those requests before closing anyone's input.
    nefor.engine.defer(done)
  end,
  close_input = nefor.engine.close_input,
  finish_journal = sessions.finish_after_flush,
  report = function(err)
    io.stderr:write("nefor: session finalization failed: " .. tostring(err) .. "\n")
    io.stderr:flush()
  end,
  exit = nefor.engine.exit,
}

-- ============================================================================
-- Start a session
-- ============================================================================

-- Install these before anything can publish or start. Keep routing and
-- process-loss participants explicit here; the executor only calls the hooks.
local opening, instructions
local delivery = {
  gate = TOOL_GATE, file_source = FILE_SOURCE, graph_host = mag.name,
  conversation_reader = conversation_manager_actor.name, screen = "nefor-tui",
}
delivers_to = require("runtime.delivery-route").predicate(delivery)
require("runtime.executor-hooks")({
  basic_tools = basic_tools, actions = actions, lead_workflow = lead_workflow,
  providers = provider_specs, gate = gate_spec, tool_gate = TOOL_GATE,
  file_source = FILE_SOURCE, mag = mag, shutdown = shutdown,
  instructions = function() return instructions end,
  cli_process_exit = function() return opening and opening.cli_process_exit end,
})

-- Wire process loss and the frontend deadline before launching Git.
if prepare_project_skills then
  instructions = require("frontend.instruction_startup").new {
    peer = git_worktree_tools.name, prepare = prepare_project_skills,
    resolve = gate_spec.resolve_instruction_scope,
    timeout_ms = tui_channel and settings.startup_timeout_ms or nil,
    failed = function(message) opening.fail_startup(message) end,
  }
end

local saved_id = startup.session_id
local frontend_startup = require("frontend.startup")
-- Connect the chat actor and listen before any opening rows arrive.
-- The TUI can keep drawing across a switch; exec waits for a ready provider.
local opening_err
opening, opening_err = frontend_startup.prepare {
  startup = startup, channel = private_channel,
  replacement_request_id = replacement_request_id, resume_id = resume_id,
  preferences = cfg, sessions = sessions, saved_sessions = saved_sessions,
  loop = agentic_loop, shutdown = shutdown,
  instructions = instructions, timeout_ms = settings.startup_timeout_ms,
  stop_startup = stop_startup, apply_mode = startup_args.apply_mode,
  required_plugins = { mag.name, TOOL_GATE, git_worktree_tools.name, FILE_SOURCE },
  selected_provider = selected_provider, tool_readiness = tool_readiness,
  tool_gate = TOOL_GATE, provider_peers = provider_peers, inspector = inspector_transport,
  validate_import = conversation_manager.validate_import,
  when_terminal_projection_ready = lead_workflow.when_terminal_projection_ready,
}
if opening_err then return stop_startup(opening_err) end
if opening.listen then opening.listen() end

-- Attach the whole set so replay and live input reach the same readers.
actor.install()
for _, spec in ipairs(actors) do
  actor.spawn(spec)
  if spec.command then shutdown.started(spec.name) end
end
-- Graphs depend on shared types, not on a particular plugin's wire format.
require("libs.generic-provider").declare()
require("libs.generic-tool").declare()

-- Catching up on an earlier Git hello can immediately ask Actions for the
-- root. Both Actions and the gate's Git result reader must already be attached.
if instructions then instructions.listen() end

-- Stage saved history without opening the journal for writes yet.
local journal = require("runtime.session-opening").stage {
  sessions = sessions, saved_id = saved_id, resume_id = resume_id, request_id = opening.request_id,
  validate = conversation_manager.validate_import,
  prepare_screen = opening.prepare_import,
  stopping = shutdown.stopping,
}
-- Open only after instruction discovery, so the first turn sees both the
-- restored conversation and today's instructions.
journal.open_when_ready(instructions, function(session_id)
  opening.admit_first_input(session_id)
end)
