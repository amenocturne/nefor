-- How to build an agent with Nefor
--
-- A person types into the TUI, or passes one prompt to the headless CLI. The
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
local argv = nefor.runtime.argv

-- `nefor run --help` prints fixed text and starts nothing. The wrapper keeps
-- bare `nefor --help` for itself. Skip option values here as the startup
-- parser isn't available until packages are loaded.
do
  local takes_value = {
    ["--frontend"] = true, ["--prompt"] = true, ["--format"] = true,
    ["--session"] = true, ["--resume"] = true, ["--mode"] = true,
  }
  local i = argv[1] == "--channel" and 3 or 1
  while i <= #argv do
    local arg = argv[i]
    if arg == "--help" then
      io.stdout:write(dofile(EXAMPLE_ROOT .. "/runtime/usage.lua"))
      io.stdout:flush()
      return nefor.engine.exit(0)
    end
    i = i + (takes_value[arg] and 2 or 1)
  end
end

-- The one place a startup error becomes a stop: it prints the error and ends
-- the engine. After startup, errors are reported to the person instead.
local function stop_startup(err, status)
  local message = err.message
  if err.code ~= "invalid_startup_arguments" then
    message = err.code .. ": " .. message
  elseif err.location then
    message = ("%s:%d: %s"):format(err.location.short_src, err.location.currentline, message)
  end
  io.stderr:write("nefor: " .. message .. "\n")
  io.stderr:flush()
  nefor.engine.exit(status or 2)
end

-- ============================================================================
-- Choose the agent
-- ============================================================================

local function env_value(name)
  local value = os.getenv(name)
  if value ~= "" then return value end
end

local limits = dofile(EXAMPLE_ROOT .. "/config/limits.lua")

local settings = {
  -- Where packages come from (config/packages.lua). A package named here is
  -- used from that local directory as it is, instead of its pinned remote.
  package_checkouts = {
    nefor = env_value("NEFOR_DEV_DIR"),
    -- Test/dev-only: offline tests reuse Cargo's checkout of the pinned MAG dependency.
    mag = env_value("NEFOR_TEST_MAG_DIR"),
  },
  startup_timeout_ms = tonumber(os.getenv("NEFOR_STARTUP_TIMEOUT_MS")) or limits.startup_timeout_ms,
  -- Where session journals are saved.
  sessions_root = env_value("NEFOR_SESSIONS_DIR") or (nefor.fs.data_root() .. "/sessions"),
  -- Where the skill tools look for skills; config/local.lua can replace the
  -- list. Relative folders are looked up in each project the agent works in.
  skills_folders = { ".claude/skills", ".codex/skills", ".nefor/skills" },
  -- The mock provider's behaviour script. Relative paths resolve against this
  -- folder; a test can name its own scenario.
  mock_script = os.getenv("NEFOR_MOCK_PROVIDER_SCRIPT") or "mock-provider/init.lua",
  -- What every agent's model runs with besides the person's choice of
  -- provider, model and effort. The example's providers do no automatic
  -- compaction.
  compaction_policy = { kind = "Disabled" },
  -- The lead graph, and what the lead says when the ChatGPT provider needs a
  -- sign-in.
  lead_entry = "agentic-loop/lead.mag",
  login_message = "Sign in to the ChatGPT provider before retrying this request.",
}

-- How the OpenAI-compatible providers retry a request that failed in transit.
local transport_retry = {
  max_attempts = 8,
  max_rounds = 6,
  backoff_multiplier = 2,
  initial_delay_ms = 500,
  max_delay_ms = 30000,
  round_cooldown_ms = 60000,
  jitter_bps = 1000,
  response_headers_timeout_ms = 120000,
}

-- Providers. Mock is always there; each live provider starts only when it is
-- the default, enabled in config/local.lua, or enabled by its environment
-- variable. `kind` selects the binary and the message translator.
local function configured_providers(cfg, usage_ids)
  local function enabled(name, env_name)
    local v = os.getenv(env_name)
    return cfg.default_provider == name or cfg.local_options[name]
      or v == "1" or v == "true" or v == "TRUE" or v == "yes" or v == "YES"
  end
  -- The status line follows both paid providers' usage.
  local function statusline_subscription()
    return { subscription_id = "example-statusline", usage_ids = { usage_ids.chatgpt, usage_ids.openrouter } }
  end

  local providers = {
    { kind = "mock", name = "mock-plugin", mock_script = settings.mock_script },
  }

  if enabled("chatgpt", "NEFOR_ENABLE_CHATGPT") then
    providers[#providers + 1] = {
      kind = "chatgpt",
      name = "chatgpt",
      usage = {
        subscribe = statusline_subscription(),
        exposures = {
          { usage_id = usage_ids.chatgpt, initial = { kind = "unknown" } },
        },
        -- The plan's rate-limit windows, read from the provider's account.
        subscription = {
          usage_id = usage_ids.chatgpt,
          request_kind = "chatgpt.usage.requested",
          updated_kind = "chatgpt.usage.updated",
          error_kind = "chatgpt.usage.error",
          extract = require("chatgpt-provider").usage_reading,
        },
      },
    }
  end

  if enabled("openrouter", "NEFOR_ENABLE_OPENROUTER") then
    providers[#providers + 1] = {
      kind = "openai",
      transport_retry = transport_retry,
      name = "openrouter",
      base_url = "https://openrouter.ai/api",
      -- The provider reads OPENAI_PROVIDER_API_KEY; set it to the OpenRouter
      -- key when this instance is enabled.
      request_additions = { usage = { include = true } }, -- OpenRouter cost opt-in
      usage = {
        subscribe = statusline_subscription(),
        exposures = {
          { usage_id = usage_ids.openrouter, initial = { kind = "unknown" } },
        },
        -- The session's total cost, added up from each reply.
        contributions = {
          {
            usage_id = usage_ids.openrouter,
            extension = "cost",
            byok_extension = "is_byok",
            currency = "USD",
            event_kind = "openrouter.usage.cost_contribution.recorded",
          },
        },
      },
    }
  end

  if enabled("ollama", "NEFOR_ENABLE_OLLAMA") then
    providers[#providers + 1] = {
      kind         = "openai",
      transport_retry = transport_retry,
      name         = "ollama",
      static_token = "ollama-local",
      base_url     = "http://localhost:11434",
    }
  end
  return providers
end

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

-- The names the actors share. Tool sources register with the gate, MAG and
-- the providers send tool calls to it; basic-tools is the file source the
-- gate and MAG route file calls to; actions carries out workflow actions.
local TOOL_GATE = "tool-gate"
local FILE_SOURCE = "basic-tools"
local ACTIONS = "actions"

-- ============================================================================
-- Load dependencies
-- ============================================================================

-- The nefor program passes its private channel first, before the run argv.
local private_channel
if argv[1] == "--channel" then
  private_channel = argv[2]
  if not private_channel or private_channel == "" or private_channel:sub(1, 2) == "--" then
    return stop_startup { code = "private_frontend", message = "Missing wrapper channel path" }
  end
  argv = { table.unpack(argv, 3) }
end
-- Package preparation is a one-shot launch that installs packages and exits.
local prepare_packages = #argv == 1 and argv[1] == "--prepare-packages"

local compatible_engine = "0.4.0"
if nefor.engine.release_version ~= compatible_engine then
  return stop_startup { code = "engine_version", message = ("This example needs engine %s; running %s. Build and run the example from this checkout.")
    :format(compatible_engine, nefor.engine.version()) }
end

-- Let the package manager install the libraries and the command classifier
-- rather than asking everyone who tries the example to find matching copies.
local packages, package_err = dofile(EXAMPLE_ROOT .. "/runtime/bootstrap.lua")(EXAMPLE_ROOT,
  settings.package_checkouts, prepare_packages)
if package_err then return stop_startup(package_err) end
if packages.prepared then return nefor.engine.exit(0) end
local runtime, classifier = packages.runtime, packages.classifier

local startup_args = require("libs.startup")
local startup, parse_err = startup_args.parse(argv)
if parse_err then return stop_startup(parse_err) end
-- The TUI runs only through the nefor program. A session switch starts this
-- config again with the request that asked for it.
local replacement_request_id
if startup.frontend == "tui" then
  if not private_channel then
    return stop_startup { code = "private_frontend", message = "The TUI frontend runs only through the nefor program's channel" }
  end
  replacement_request_id = os.getenv("NEFOR_PRIVATE_SESSION_REQUEST_ID")
  if not require("libs.sessions.replay").optional_id(replacement_request_id) then
    return stop_startup { code = "private_frontend", message = "Invalid wrapper session request ID" }
  end
end

-- The stock defaults, overridden by config/local.lua and the environment.
local defaults = require("config.defaults")
local cfg, config_err = require("runtime.preferences").resolve(defaults)
if config_err then return stop_startup(config_err, 1) end
local provider_settings = configured_providers(cfg, defaults.usage_ids)
for _, provider in ipairs(cfg.extra_providers or {}) do provider_settings[#provider_settings + 1] = provider end

-- What each provider kind runs: its binary, and the translator between its
-- wire messages and the shared ones. Its argv comes from
-- runtime/provider-command.lua. mock-plugin speaks the openai-provider's wire
-- protocol. The ChatGPT translator declares the provider's own tools to the
-- gate.
local provider_kinds = {
  mock = { binary = "mock-plugin", translator = "openai-provider" },
  openai = { binary = "openai-provider", translator = "openai-provider" },
  chatgpt = { binary = "chatgpt-provider", translator = "chatgpt-provider", sends_tools = true },
}

-- Find the binaries this config starts before any actor exists; a missing
-- provider is a startup error too.
local required = { "tool-gate", "basic-tools", "git-worktree", "mag-plugin" }
for _, p in ipairs(provider_settings) do
  local kind = provider_kinds[p.kind]
  if not kind then
    return stop_startup({
      code = "unknown_provider_kind",
      message = "examples/nefor-agent/init.lua: unknown provider kind: " .. tostring(p.kind),
    }, 1)
  end
  required[#required + 1] = kind.binary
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

-- MAG authoring: what the lead and its workflow agents are told about MAG,
-- and where the compiler finds modules. The compiler and the authoring prompt
-- use the same ordered roots.
local NEFOR_MAG_ROOT = runtime.roots.mag
local MAG_BOOK = packages.mag.path .. "/book/01. core"
local mag_module_roots = {
  { name = "mag", path = packages.mag.path .. "/lib" },
  { name = "nefor-mag", path = NEFOR_MAG_ROOT .. "/lib" },
  { name = "config", path = EXAMPLE_ROOT .. "/mag/lib" },
}
local MAG_MODULE_ROOTS = {}
for i, root in ipairs(mag_module_roots) do MAG_MODULE_ROOTS[i] = root.path end
local MAG_PROJECT_BUILD = { cache_dir = nefor.fs.data_root() .. "/mag/cache" }
local prompts_lib = require("runtime.prompts")
local mag_authoring = {
  reasoner_intro = prompts_lib.fragment(EXAMPLE_ROOT, "reasoners"),
  guides = {
    {
      title = "MAG in Five Minutes",
      path = MAG_BOOK .. "/00. MAG in Five Minutes.md",
    },
    {
      title = "Nefor MAG in Five Minutes",
      path = NEFOR_MAG_ROOT .. "/book/02. nefor/00. Nefor MAG in Five Minutes.md",
    },
  },
  book_path = MAG_BOOK .. "/README.md",
  module_roots = mag_module_roots,
  -- Embedded in the prompt: what every workflow is written against (this
  -- config's agent module, the data types agents and commands exchange, and
  -- the shell step). The modules with `embed = false` are listed by path
  -- only, for a task that needs them.
  public_modules = {
    EXAMPLE_ROOT .. "/mag/lib/agents.mag",
    NEFOR_MAG_ROOT .. "/lib/nefor/contracts.mag",
    NEFOR_MAG_ROOT .. "/lib/nefor/shell.mag",
    { path = NEFOR_MAG_ROOT .. "/lib/nefor.mag", embed = false },
    { path = NEFOR_MAG_ROOT .. "/lib/nefor/workflow.mag", embed = false },
    { path = NEFOR_MAG_ROOT .. "/lib/nefor/process.mag", embed = false },
    { path = NEFOR_MAG_ROOT .. "/lib/nefor/path.mag", embed = false },
    { path = NEFOR_MAG_ROOT .. "/lib/nefor/worktree.mag", embed = false },
    { path = NEFOR_MAG_ROOT .. "/lib/nefor/collections.mag", embed = false },
    { path = NEFOR_MAG_ROOT .. "/lib/nefor/retry.mag", embed = false },
    { path = NEFOR_MAG_ROOT .. "/lib/nefor/actors.mag", embed = false },
  },
  -- The toolsets agents can be given, from mag/lib/nefor/toolsets.json.
  toolsets = {
    manifest = EXAMPLE_ROOT .. "/mag/lib/nefor/toolsets.json",
    names = {
      { key = "read_only", name = "nefor.read_only_tools" },
      { key = "general", name = "nefor.general_tools" },
      { key = "lead", name = "lead", ambient = false },
    },
  },
}

local chat_protocol = require("nefor.chat_protocol")
local ncp            = require("core.ncp")
ncp.set_protocol_name("nefor-agent")
local actor          = require("core.actor")

-- Build the pieces now so the frontend and shutdown can use these same actor
-- specs. Attaching them to the bus is a separate step, below.
local actors = {}
local function include(spec)
  actors[#actors + 1] = spec
end

-- Save the conversation facts so providers can rebuild context on resume.
-- The full private tool reply is for this round; the recorded result is the
-- bounded text that can be reconstructed without reading an output file.
local sessions_factory = require("libs.sessions")
local conversation_manager = require("libs.conversation-manager.runtime")
local resuming = startup.session_id ~= nil
local tui_channel = startup.frontend == "tui" and private_channel or nil
-- The TUI imports even a new session's opening, so its screen comes from the
-- same rows as a resumed one.
local import_opening = tui_channel ~= nil or resuming
local sessions, sessions_err = sessions_factory.new {
  root = settings.sessions_root,
  allow_empty_handoff = tui_channel ~= nil,
}
local resume_id = startup.session_id and sessions_factory.new_resume_id()
if sessions_err then return stop_startup(sessions_err) end
include(sessions)
local read_only_tools = require("read-only-tools")
local project_skills, prepare_project_skills = read_only_tools.deferred_project_notice(skills_folders, instruction_cwd)
local prompts        = prompts_lib.load(EXAMPLE_ROOT, model_context)

-- The lead's system prompt ends with where the agent is working.
local cwd = nefor.engine.cwd()
mag_authoring.trailing_sections = {
  "Nefor MAG Book: `" .. NEFOR_MAG_ROOT .. "/book/02. nefor/README.md`",
  cwd and ("\n\n# Runtime Context\n\n## Working directory\n\n`" .. cwd .. "`") or "",
}
-- A malformed toolsets manifest raises; it stops startup like any other error.
local mag_ok, mag_docs, mag_docs_err = pcall(require("libs.mag-context").new, mag_authoring)
if not mag_ok then return stop_startup { code = "invalid_mag_context", message = tostring(mag_docs) } end
if mag_docs_err then return stop_startup(mag_docs_err) end

-- Every agent's context: the MAG authoring text plus the skills available in
-- the working directory.
local function compose_context(base, opts)
  opts = opts or {}
  local here = nefor.engine.cwd()
  local skills = here and read_only_tools.context(skills_folders, here) or ""
  if skills ~= "" then
    local composed_opts = {}
    for key, value in pairs(opts) do composed_opts[key] = value end
    local trailing = { table.unpack(opts.trailing_sections or {}) }
    trailing[#trailing + 1] = skills
    composed_opts.trailing_sections = trailing
    opts = composed_opts
  end
  return mag_docs:compose(base, opts)
end

-- What each agent's model runs with (runtime/model-snapshot.lua).
local model_snapshot = require("runtime.model-snapshot")(settings.compaction_policy)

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
  model            = cfg.default_model,
  reasoning_effort = cfg.default_reasoning_effort,
  system           = prompts.lead,
  compose_context  = compose_context,
  lead_program = {
    project_build = MAG_PROJECT_BUILD,
    source_dir = EXAMPLE_ROOT,
    entry      = settings.lead_entry,
    module_roots = MAG_MODULE_ROOTS,
  },
}
if loop_err then return stop_startup(loop_err) end
include(agentic_loop)

local tools = require("libs.compositors.tools")
-- tool-gate decides each call from the caller's approval policy, the tool's
-- own assessment and the permission mode. What a call means is defined by
-- each tool, where the tools are built below.
local tool_gate_argv = { executables["tool-gate"] }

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

-- Give agents file access through the tool gate. Keep the full read reply
-- between the file tool and MAG rather than copying it into the journal.
local transport = {
  now = nefor.engine.now, encode = nefor.json.encode,
  check_frame = nefor.engine.check_frame, try_send = nefor.engine.try_send,
  mint = require("core.envelope").uuid_lite,
}
local function with_transport(options)
  return setmetatable(options, { __index = transport })
end
local private_tool_replies = require("libs.compositors.private-tool-replies")
local private_tool_transport = private_tool_replies.new(with_transport { source = FILE_SOURCE })
local basic_tools, basic_tools_err = tools.basic_actor_spec {
  binary = executables["basic-tools"],
  actions = actions,
  gate = TOOL_GATE,
  on_capability_lost = agentic_loop.capability_lost,
  observe_file_dispatch = function(env, done) observe_action_scope(env, done) end,
  max_read_bytes = model_context.item_limit,
  prepared_writes = require("runtime.write-folders").new(nefor.engine.cwd(), approval_settings.additional_write_folders),
  private_file_result_transport = private_tool_transport,
  publish_private_file_failure = function(id) return ncp.report_private_tool_terminal_failure("mag", id) end,
}
if basic_tools_err then return stop_startup(basic_tools_err) end
include(basic_tools)
tool_gate_argv[#tool_gate_argv + 1] = "--file-tool-source"
tool_gate_argv[#tool_gate_argv + 1] = basic_tools.name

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
local gate_spec, gate_err = tools.gate_spec(TOOL_GATE, tool_gate_argv, {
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
-- The store behind the conversation reader (built below, after MAG).
local conversation_service = require("libs.conversation-manager.service").new()
local provider = require("libs.compositors.provider")
local provider_specs = {}
local provider_peers = {}
local function selected_provider()
  return agentic_loop.model_snapshot().provider
end
for _, p in ipairs(provider_settings) do
  provider_peers[p.name] = true
  local kind = provider_kinds[p.kind]
  local argv_for = require("runtime.provider-command")[p.kind]
  local command = argv_for(executables[kind.binary], p, { root = EXAMPLE_ROOT, lua_root = LUA_ROOT })
  local spec, err = provider.spawn_spec(p.name, command, {
    translator = require(kind.translator).translator,
    tool_gate = kind.sends_tools and TOOL_GATE or nil,
    static_token = p.static_token,
    selected_provider = selected_provider,
    conversations = require("libs.provider-history").new { import_opening = import_opening and resume_id },
    import_opening = import_opening and resume_id,
    project_skill_notice = project_skills,
    request_additions = p.request_additions,
    usage = p.usage,
  })
  if err then return stop_startup(err) end
  provider_specs[#provider_specs + 1] = spec
  include(spec)
end

-- Both the lead and its workflows use the same MAG runtime, so the same
-- tool policy applies whether a call comes from the lead or another graph.
local settlement_ingress = require("libs.conversation-manager.settlement-ingress").new(with_transport {
  item_limit = model_context.item_limit,
})
local inspector_transport = startup.frontend == "tui"
  and require("libs.conversation-manager.inspector-transport").new(transport)
-- The runtime exports this same registry to the compiler and announces
-- its contracts and approval rules to lead-workflow in mag.hello.
local config_root = EXAMPLE_ROOT:sub(1, 1) == "/" and EXAMPLE_ROOT or nefor.engine.cwd() .. "/" .. EXAMPLE_ROOT
local mag = require("runtime.mag-transport")({
  executables["mag-plugin"],
  "--nodes", config_root .. "/runtime/mag-nodes.json",
  "--tool-gate", TOOL_GATE,
  "--actions", actions.name,
  "--file-tool-source", basic_tools.name,
  "--lua-root", LUA_ROOT,
  "--data-root=" .. nefor.fs.data_root(),
}, {
  settlement_ingress = settlement_ingress, private_tool_transport = private_tool_transport,
})
include(mag)

-- The graph schedules these steps, but the config counts retries and asks
-- actions to run commands after the gate has approved the workflow.
local node_actor = require("runtime.mag-node")
include(node_actor(require("runtime.mag-retry")))
include(node_actor(require("runtime.mag-process"), actions.name))

-- Check the toolsets against the tools the sources actually define before
-- anything starts. A provider whose translator declares tools adds its own.
local sources = { basic_tools.source, read_only_tools_actor.source, lead_workflow.source }
for _, spec in ipairs(provider_specs) do
  if spec.source then sources[#sources + 1] = spec.source end
end
local tool_readiness, membership_err = require("libs.tool").validate_toolsets(mag_docs.selected_toolsets, sources)
if membership_err then return stop_startup(membership_err) end

-- conversation-manager: the conversation reader.
local conversation_manager_actor = conversation_manager.build({
  service = conversation_service,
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

-- Give providers and tools shared types so graphs can use either without
-- depending on a particular plugin's message format.
local function declare_types()
  require("libs.generic-provider").declare()
  require("libs.generic-tool").declare()
end

-- The executor calls these three globals:
--   dispatch(log)                       delivers new log rows to the processes,
--                                       by the route in runtime/delivery-route.lua;
--   invoke_from_plugin(source, payload) takes a line a process wrote;
--   on_process_observation(observation) reports a process that stopped,
--                                       after its last output was read.
_G.dispatch = require("runtime.delivery-route").new {
  gate = TOOL_GATE, file_source = FILE_SOURCE, graph_host = mag.name,
  conversation_reader = conversation_manager_actor.name, screen = "nefor-tui",
}
_G.invoke_from_plugin = function(source, payload) ncp.invoke_from_plugin(source, payload) end
local opening
_G.on_process_observation = require("runtime.process-loss") {
  basic_tools = basic_tools, actions = actions, lead_workflow = lead_workflow,
  providers = provider_specs, gate = gate_spec, tool_gate = TOOL_GATE,
  file_source = FILE_SOURCE, mag = mag.name, shutdown = shutdown,
  instructions = function() return opening and opening.instructions end,
  cli_process_exit = function() return opening and opening.cli_process_exit end,
}

local function start_actors()
  actor.install()
  for _, spec in ipairs(actors) do
    actor.spawn(spec)
    if spec.command then shutdown.started(spec.name) end
  end
end

local saved_id = startup.session_id
local frontend_startup = require("frontend.startup")
local opening_err
opening, opening_err = frontend_startup.prepare {
  startup = startup, channel = private_channel, tui_channel = tui_channel,
  replacement_request_id = replacement_request_id, resume_id = resume_id,
  preferences = cfg, sessions = sessions, loop = agentic_loop, shutdown = shutdown,
  git_peer = git_worktree_tools.name, timeout_ms = settings.startup_timeout_ms,
  prepare_instructions = prepare_project_skills, resolve_instructions = gate_spec.resolve_instruction_scope,
  required_plugins = { mag.name, TOOL_GATE, git_worktree_tools.name, FILE_SOURCE },
  selected_provider = selected_provider, tool_readiness = tool_readiness,
  tool_gate = TOOL_GATE, provider_peers = provider_peers, inspector = inspector_transport,
  validate_import = conversation_manager.validate_import,
  when_terminal_projection_ready = lead_workflow.when_terminal_projection_ready,
}
if opening_err then return stop_startup(opening_err) end
if opening.frontend then opening.frontend.start() end

-- Attach the whole set before publishing anything the actors need to fold.
start_actors()
declare_types()

-- Restore the saved history while the instruction scope is being resolved.
-- The first turn must see both the saved conversation and today's instructions.
local journal = require("runtime.session-opening").stage {
  sessions = sessions, saved_id = saved_id, resume_id = resume_id, request_id = opening.request_id,
  validate = conversation_manager.validate_import,
  prepare_screen = opening.frontend and opening.frontend.prepare_import,
}
local function begin_session()
  if shutdown.stopping() then return end
  local session_id = journal.open()
  if tui_channel and not session_id and not resuming and not replacement_request_id then
    local message = "Could not open a new session"
    if not opening.instructions then return stop_startup({ code = "private_session_open_failed", message = message }, 1) end
    io.stderr:write("nefor: " .. message .. "\n")
    return shutdown.stop(1)
  end

  -- Give the screen its opening before it accepts input. The headless CLI
  -- submits its one prompt when the session and its selected provider are ready.
  if tui_channel and session_id then
    require("core.envelope").emit_as("nefor-tui", nil, chat_protocol.surface_ready {})
  end
  local first_prompt = session_id and tui_channel and startup.prompt
  if resuming and first_prompt then frontend_startup.submit_initial_prompt(first_prompt, agentic_loop, true) end
  startup_args.apply_mode(startup, agentic_loop)
  if not resuming and first_prompt then frontend_startup.submit_initial_prompt(first_prompt, agentic_loop, false) end
end
if opening.instructions then opening.instructions.then_activate(begin_session, journal.discard) else begin_session() end
