-- The example agent: what it is made of and how it starts.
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
-- A workflow the lead starts runs in `mag` too. Starting it is approved as a
-- whole, node by node; its shell and Git worktree steps then go to the
-- actions actor.
--
-- Every actor reads the same log. The session journal saves it to disk, and
-- the conversation reader rebuilds each conversation's context from it for
-- the next turn. A few exchanges between two processes, such as a file call's
-- approval, are delivered only to the two (runtime/file-approval-route.lua).
-- The TUI is the nefor program's own: it reaches this config over a private
-- channel and works with the same actors as the CLI.
--
-- The file reads top-down: the actors below, then
--   Settings  every choice the agent runs with (its limits: config/limits.lua);
--   Packages  install and load nefor and the `da` command classifier;
--   Actors    build each actor from those settings;
--   Start     open the session and start the actors.

-- The actors, in the order they start. Each is built under Actors with the
-- same name. The lead's and the workflows' install steps run right before
-- they start: they register handlers or put rows on the log.
local START_ORDER = {
  "sessions",             -- the session journal: saves the log, resumes it
  "conversation-manager", -- the conversation reader: each conversation's context
  "shared types",         -- the provider and tool types plugins translate to
  "agentic-loop",         -- hosts the lead graph across turns (installs first)
  "providers",            -- the model providers, one process each
  "mag",                  -- runs the lead graph and every workflow
  "lead-workflow",        -- the MAG workflow tools (installs first)
  "read-only-tools",      -- the skill tools: instruction files and skills
  "tool-validator",       -- classifies commands with `da`
  "tool-gate",            -- judges and routes every tool call
  "actions",              -- carries out actions such as shell scripts
  "git-worktree",         -- creates and opens Git worktrees
  "basic-tools",          -- reads and writes files
}

local EXAMPLE_ROOT = NEFOR_CONFIG_DIR or "."
local argv = nefor.runtime.argv

-- `nefor run --help` prints fixed text and starts nothing. The wrapper keeps
-- bare `nefor --help` for itself.
for _, arg in ipairs(argv) do
  if arg == "--help" then
    io.stdout:write(dofile(EXAMPLE_ROOT .. "/config/usage.lua"))
    io.stdout:flush()
    return nefor.engine.exit(0)
  end
end

-- Repository tests can observe or adjust the composition at a few named
-- moments through config/fixture.lua. Without a test fixture, each moment
-- returns its value unchanged.
local function fixture(moment, value)
  local ok, result = pcall(dofile(EXAMPLE_ROOT .. "/config/fixture.lua").run, moment, value)
  if not ok then return nil, { code = "example_fixture_failed", message = tostring(result) } end
  return result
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
-- Settings
-- ============================================================================

local function env_value(name)
  local value = os.getenv(name)
  if value ~= "" then return value end
end

local limits = dofile(EXAMPLE_ROOT .. "/config/limits.lua")

local settings = {
  -- Where packages come from (config/packages.lua). A package named here is
  -- used from that local directory as it is, instead of its pinned remote.
  -- NEFOR_DEV_DIR names a nefor checkout to develop against; every other
  -- package stays pinned.
  package_checkouts = { nefor = env_value("NEFOR_DEV_DIR") },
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
  -- MAG skips writing a tool-feedback snapshot that would repeat what the
  -- session writer already saved, when the writer can prove it
  -- (runtime/mag-writer-evidence.lua). NEFOR_DEFER_STOCK_TOOL_FEEDBACK=0 writes
  -- every snapshot; the MAG process reads the same switch.
  defer_tool_feedback = os.getenv("NEFOR_DEFER_STOCK_TOOL_FEEDBACK") == nil
    or os.getenv("NEFOR_DEFER_STOCK_TOOL_FEEDBACK") == "1",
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
-- variable. `kind` says how it is started (provider_kinds, under Packages).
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
  -- compared after resolving links (config/write-folders.lua).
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
-- Packages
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

local package_checkouts, checkouts_err = fixture("package-checkouts", settings.package_checkouts)
if checkouts_err then return stop_startup(checkouts_err) end
-- Check that the engine was built from the nefor package's commit (if not,
-- startup stops and says what to rebuild or reinstall), install what is
-- missing, and load the packages (runtime/bootstrap.lua).
local packages, package_err = dofile(EXAMPLE_ROOT .. "/runtime/bootstrap.lua")(EXAMPLE_ROOT,
  package_checkouts, prepare_packages)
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
local cfg, config_err = require("config.preferences").resolve(defaults)
if config_err then return stop_startup(config_err, 1) end
local provider_settings = configured_providers(cfg, defaults.usage_ids)
for _, provider in ipairs(cfg.extra_providers or {}) do provider_settings[#provider_settings + 1] = provider end

-- What each provider kind runs: its binary, and the translator between its
-- wire messages and the shared ones. Its argv comes from
-- config/provider-command.lua. mock-plugin speaks the openai-provider's wire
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
-- Actors
-- ============================================================================

-- The provider of the person's selection; an empty name selects Ollama.
local lead_provider = type(cfg.default_provider) == "string" and cfg.default_provider ~= ""
  and cfg.default_provider or "ollama"
local skills_folders = cfg.local_options.skills_folders or settings.skills_folders
local SHELL_CLASSIFIER = classifier.roots.bin .. "/da"
local classifier_args = require("config.classifier")
local instruction_cwd = nefor.engine.cwd()

-- MAG authoring: what the lead and its workflow agents are told about MAG,
-- and where the compiler finds modules. The compiler and the authoring prompt
-- use the same ordered roots.
local MAG_PACKAGE_ROOT = runtime.roots.mag
local mag_module_roots = {
  { name = "nefor-mag", path = MAG_PACKAGE_ROOT .. "/lib" },
  { name = "config", path = EXAMPLE_ROOT .. "/mag/lib" },
}
local MAG_MODULE_ROOTS = {}
for i, root in ipairs(mag_module_roots) do MAG_MODULE_ROOTS[i] = root.path end
local MAG_PROJECT_BUILD = { cache_dir = nefor.fs.data_root() .. "/mag/cache" }
local prompts_lib = require("config.prompts")
local mag_authoring = {
  reasoner_intro = prompts_lib.fragment(EXAMPLE_ROOT, "reasoners"),
  guides = {
    {
      title = "MAG in Five Minutes",
      path = MAG_PACKAGE_ROOT .. "/book/01. core/00. MAG in Five Minutes.md",
    },
    {
      title = "Nefor MAG in Five Minutes",
      path = MAG_PACKAGE_ROOT .. "/book/02. nefor/00. Nefor MAG in Five Minutes.md",
    },
  },
  book_path = MAG_PACKAGE_ROOT .. "/book/README.md",
  module_roots = mag_module_roots,
  -- Embedded in the prompt: what every workflow is written against (this
  -- config's agent module, the data types agents and commands exchange, and
  -- the shell step). The modules with `embed = false` are listed by path
  -- only, for a task that needs them.
  public_modules = {
    EXAMPLE_ROOT .. "/mag/lib/agents.mag",
    MAG_PACKAGE_ROOT .. "/lib/nefor/contracts.mag",
    MAG_PACKAGE_ROOT .. "/lib/nefor/shell.mag",
    { path = MAG_PACKAGE_ROOT .. "/lib/nefor.mag", embed = false },
    { path = MAG_PACKAGE_ROOT .. "/lib/nefor/workflow.mag", embed = false },
    { path = MAG_PACKAGE_ROOT .. "/lib/nefor/process.mag", embed = false },
    { path = MAG_PACKAGE_ROOT .. "/lib/nefor/path.mag", embed = false },
    { path = MAG_PACKAGE_ROOT .. "/lib/nefor/worktree.mag", embed = false },
    { path = MAG_PACKAGE_ROOT .. "/lib/nefor/collections.mag", embed = false },
    { path = MAG_PACKAGE_ROOT .. "/lib/nefor/retry.mag", embed = false },
    { path = MAG_PACKAGE_ROOT .. "/lib/nefor/actors.mag", embed = false },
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
local _, composition_fixture_err = fixture("composition-start")
if composition_fixture_err then return stop_startup(composition_fixture_err) end

-- sessions: the session journal.
local sessions_factory = require("libs.sessions")
local conversation_manager = require("libs.conversation-manager.runtime")
local resuming = startup.session_id ~= nil
local tui_channel = startup.frontend == "tui" and private_channel or nil
-- The TUI imports even a new session's opening, so its screen comes from the
-- same rows as a resumed one.
local import_opening = tui_channel ~= nil or resuming
local writer_evidence = require("runtime.mag-writer-evidence").new(settings.defer_tool_feedback, limits.writer_evidence)
local sessions, sessions_err = sessions_factory.new {
  root = settings.sessions_root,
  allow_empty_handoff = tui_channel ~= nil,
  observe_flushed_tool_row = writer_evidence.observe_flushed_row,
}
local resume_id = startup.session_id and sessions_factory.new_resume_id()
if sessions_err then return stop_startup(sessions_err) end
local skill_tools    = require("skill-tools")
local project_skills, prepare_project_skills = skill_tools.deferred_project_notice(skills_folders, instruction_cwd)
local prompts        = prompts_lib.load(EXAMPLE_ROOT, limits.model_context)

-- The lead's system prompt ends with where the agent is working.
local cwd = nefor.engine.cwd()
mag_authoring.trailing_sections = {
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
  local skills = here and skill_tools.context(skills_folders, here) or ""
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

-- What each agent's model runs with (config/model-snapshot.lua).
local model_snapshot = require("config.model-snapshot")(settings.compaction_policy)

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
local git_worktree_tools, git_worktree_err = tools.git_worktree_actor_spec {
  binary = executables["git-worktree"],
  actions = actions,
}
if git_worktree_err then return stop_startup(git_worktree_err) end

-- basic-tools: reads and writes files. Its replies to MAG go over a private
-- transport, in the order of the calls, rather than through the log.
local private_tool_replies = require("libs.compositors.private-tool-replies")
local private_tool_transport = private_tool_replies.new {
  source = FILE_SOURCE, now = nefor.engine.now, encode = nefor.json.encode,
  check_frame = nefor.engine.check_frame, try_send = nefor.engine.try_send,
  mint = require("core.envelope").uuid_lite,
}
local basic_tools, basic_tools_err = tools.basic_actor_spec {
  binary = executables["basic-tools"],
  actions = actions,
  gate = TOOL_GATE,
  on_capability_lost = agentic_loop.capability_lost,
  observe_file_dispatch = function(env, done) observe_action_scope(env, done) end,
  max_read_bytes = limits.model_context.item_limit,
  prepared_writes = require("config.write-folders").new(nefor.engine.cwd(), approval_settings.additional_write_folders),
  ordered_file_approval = true,
  private_ordered_read_replies = true,
  private_file_result_transport = private_tool_transport,
  publish_private_file_failure = function(id) return ncp.report_private_tool_terminal_failure("mag", id) end,
}
if basic_tools_err then return stop_startup(basic_tools_err) end
tool_gate_argv[#tool_gate_argv + 1] = "--file-tool-source"
tool_gate_argv[#tool_gate_argv + 1] = basic_tools.name

-- lead-workflow: the MAG workflow tools. Starting a workflow is decided node
-- by node: a Git worktree step by approval_settings.worktree, and a shell or
-- process step by the command classifier. It is built before the gate
-- starts, since the gate's first hello can advertise the workflow tools.
local review = require("libs.git-worktree").review(approval_settings.worktree)
review["shell.script"] = function(policy, args) return tool_validator.classify_command(policy, args.script) end
review["process.exec"] = function(policy, args) return tool_validator.classify_argv(policy, args.argv) end
local workflow_err
lead_workflow, workflow_err = require("libs.lead-workflow").new {
  tool_gate = TOOL_GATE,
  ordered_gate_loss = true,
  async_assessment = true,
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

-- The skill tools (skill-tools/): instruction files and skills.
local read_tools, read_tools_err = skill_tools.build(skills_folders, TOOL_GATE, instruction_cwd,
  limits.model_context.item_limit)
if read_tools_err then return stop_startup(read_tools_err) end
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
  local argv_for = require("config.provider-command")[p.kind]
  local command = argv_for(executables[kind.binary], p, { root = EXAMPLE_ROOT, lua_root = LUA_ROOT })
  local spec, err = provider.spawn_spec(p.name, command, {
    translator = require(kind.translator).translator,
    tool_gate = kind.sends_tools and TOOL_GATE or nil,
    static_token = p.static_token,
    selected_provider = selected_provider,
    derive_transport_retry_notices = true,
    own_history = true, import_opening = import_opening and resume_id,
    project_skill_notice = project_skills,
    request_additions = p.request_additions,
    usage = p.usage,
  })
  if err then return stop_startup(err) end
  provider_specs[#provider_specs + 1] = spec
end

-- mag: the MAG runtime, which runs the persistent lead graph and every
-- workflow it starts. The `mag-plugin` binary is the runtime (`mag` is the
-- compiler's CLI). It loads its own kernel from the nefor package found
-- beside `--lua-root`, and sends the kernel's tool calls to `--tool-gate`.
local settlement_ingress = require("libs.conversation-manager.settlement-ingress").new {
  now = nefor.engine.now, encode = nefor.json.encode, try_send = nefor.engine.try_send,
  mint = require("core.envelope").uuid_lite, item_limit = limits.model_context.item_limit,
}
local inspector_transport = startup.frontend == "tui" and require("libs.conversation-manager.inspector-transport").new {
  now = nefor.engine.now, encode = nefor.json.encode, try_send = nefor.engine.try_send,
  check_frame = nefor.engine.check_frame, mint = require("core.envelope").uuid_lite,
} or nil
local mag = actor.identity_spec("mag", {
  executables["mag-plugin"],
  "--tool-gate", TOOL_GATE,
  "--actions", actions.name,
  "--file-tool-source", basic_tools.name,
  "--lua-root", LUA_ROOT,
  "--data-root=" .. nefor.fs.data_root(),
  "--sessions-root", settings.sessions_root,
})
-- How MAG's traffic is shaped on its way in and out (runtime/mag-transport.lua).
require("runtime.mag-transport")(mag, {
  sessions = sessions, writer_evidence = writer_evidence,
  settlement_ingress = settlement_ingress, private_tool_transport = private_tool_transport,
})

-- Check the toolsets against the tools the sources actually define before
-- anything starts. A provider whose translator declares tools adds its own.
local sources = { basic_tools.source, read_tools.source, lead_workflow.source }
for _, spec in ipairs(provider_specs) do
  if spec.source then sources[#sources + 1] = spec.source end
end
local tool_readiness, membership_err = require("libs.tool").validate_toolsets(mag_docs.selected_toolsets, sources)
if membership_err then return stop_startup(membership_err) end

-- conversation-manager: the conversation reader.
local conversation_reader = conversation_manager.build({
  service = conversation_service,
  read_imported = import_opening,
  resume_id = resume_id,
  settlement_ingress = settlement_ingress,
  inspector_transport = inspector_transport,
  private_tool_result_lookup_only = true,
})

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
-- Start
-- ============================================================================

-- The shared provider and tool types every plugin translates to.
local function declare_types()
  require("libs.generic-provider").declare()
  require("libs.generic-tool").declare()
end

-- What starting each name in START_ORDER does. A new session declares the
-- shared types with its actors; a resumed one only once it is released, after
-- its saved rows (see activate).
local start_steps = {
  ["sessions"] = { { actors = { sessions } } },
  ["conversation-manager"] = { { actors = { conversation_reader } } },
  ["shared types"] = { { before = function() if not resuming then declare_types() end end } },
  ["agentic-loop"] = { { before = agentic_loop.install, actors = { agentic_loop } } },
  ["providers"] = { { actors = provider_specs } },
  ["mag"] = { { actors = { mag } } },
  ["lead-workflow"] = { { before = lead_workflow.install }, { actors = { lead_workflow } } },
  ["read-only-tools"] = { { actors = { read_tools } } },
  ["tool-validator"] = { { actors = { tool_validator } } },
  ["tool-gate"] = { { actors = { gate_spec } } },
  ["actions"] = { { actors = { actions } } },
  ["git-worktree"] = { { actors = { git_worktree_tools } } },
  ["basic-tools"] = { { actors = { basic_tools } } },
}
local startup_actors = {}
for _, name in ipairs(START_ORDER) do
  for _, step in ipairs(assert(start_steps[name], "no actor named " .. name)) do
    startup_actors[#startup_actors + 1] = step
  end
end

local git_startup, cli_startup_failure, cli_process_exit, cli_interrupt

-- When a process stops, every actor that depends on it hears so, and a
-- plugin that stops uncleanly is reported to the person. Outside shutdown,
-- the CLI decides what a stopped process means for its request. With the TUI,
-- any plugin but basic-tools and the gate ends the session; those two are
-- reported to MAG, and the session carries on without them.
local function on_process_observation(observation)
  local peer = observation.peer
  basic_tools.dependency_lost(peer)
  actions.on_process_observation(observation)
  lead_workflow.on_process_observation(observation)
  for _, spec in ipairs(provider_specs) do spec.on_process_observation(observation) end

  if peer == FILE_SOURCE or peer == TOOL_GATE then
    ncp.deliver_event("mag", { kind = "mag.tool_dependency_lost", dependency = peer })
  end
  if peer == FILE_SOURCE then
    -- Queue the notice behind the gate's inputs held for instruction discovery.
    gate_spec.to_plugin { { type = "event", from = "nefor-agent", ts = nefor.engine.now(),
      body = { kind = "tool.file_source_lost", dependency = peer } } }
  end
  if git_startup then git_startup.on_process_observation(observation) end
  if observation.kind ~= "exit" then return end
  local outcome = observation.outcome
  if outcome.kind ~= "clean_exit" then
    local detail = outcome.reason or outcome.code or outcome.signal or outcome.kind
    ncp.chat_popup(chat_protocol.popup {
      level = "error", title = "plugin stopped", source = "nefor-agent",
      message = string.format("%s stopped (%s)", peer, tostring(detail)),
    })
  end
  if not shutdown.stopping() then
    if cli_process_exit then cli_process_exit(peer)
    elseif peer ~= FILE_SOURCE and peer ~= TOOL_GATE then
      shutdown.exited(peer)
      shutdown.stop(outcome.kind == "clean_exit" and 0 or 1)
    end
  end
  shutdown.exited(peer)
end

-- The executor calls these three globals:
--   dispatch(log)                       delivers new log rows to the processes,
--                                       by the route in runtime/file-approval-route.lua;
--   invoke_from_plugin(source, payload) takes a line a process wrote;
--   on_process_observation(observation) reports a process that stopped,
--                                       after its last output was read.
_G.dispatch = require("runtime.file-approval-route").new {
  gate = TOOL_GATE, file_source = FILE_SOURCE, graph_host = mag.name,
  conversation_reader = conversation_reader.name, screen = "nefor-tui",
}
_G.invoke_from_plugin = function(source, payload) ncp.invoke_from_plugin(source, payload) end
_G.on_process_observation = function(observation) on_process_observation(observation) end

local _, actor_fixture_err = fixture("actor-start", startup_actors)
if actor_fixture_err then return stop_startup(actor_fixture_err) end
local function start_actors()
  actor.install()
  for _, step in ipairs(startup_actors) do
    if step.before then step.before() end
    for _, spec in ipairs(step.actors or {}) do
      actor.spawn(spec)
      if spec.command then shutdown.started(spec.name) end
    end
  end
end

-- The frontend: the CLI's one request, or the TUI's screen. Returns the ID
-- of the request that opens the session, and the TUI frontend if there is one.
local function prepare_frontend()
  -- The instruction scope: which project the skill notices are relative to.
  -- The session waits for it before it opens.
  if prepare_project_skills then
    git_startup = require("frontend.instruction_startup").install {
      peer = git_worktree_tools.name, prepare = prepare_project_skills,
      resolve = gate_spec.resolve_instruction_scope,
      timeout_ms = startup.frontend == "tui" and settings.startup_timeout_ms or nil,
      failed = function(message)
        if cli_startup_failure then return cli_startup_failure(message) end
        io.stderr:write("nefor: " .. message:gsub("%c", " ") .. "\n")
        io.stderr:flush()
        shutdown.stop(1)
      end,
    }
  end

  -- The headless CLI submits its one prompt once every process it needs is
  -- ready, prints the answer and exits after the journal has flushed.
  local request_id = replacement_request_id
  if startup.frontend == "cli" then
    local cli_err
    request_id, cli_err, cli_startup_failure, cli_process_exit, cli_interrupt = require("libs.cli").start {
      resume_id = resume_id, initial_session_id = startup.session_id, producer_id = sessions.producer_id(),
      is_ready = agentic_loop.is_ready,
      fail_request = agentic_loop.fail_request,
      interrupt_request = agentic_loop.interrupt_request,
      prompt = startup.prompt, format = startup.format, shutdown = shutdown.stop,
      readiness = {
        required_plugins = { "mag", TOOL_GATE, git_worktree_tools.name, FILE_SOURCE },
        required_provider = selected_provider,
        required_tools = tool_readiness.required_tools,
        tool_gate = TOOL_GATE,
        tool_sources = tool_readiness.tool_sources,
        timeout_ms = settings.startup_timeout_ms,
        before_timeout = git_startup and git_startup.timeout,
      },
    }
    if cli_err then return nil, cli_err end
    if private_channel then
      require("frontend.cli_interrupt").listen(private_channel, cli_interrupt)
    end
  end

  if startup.frontend == "tui" and resuming then
    request_id = request_id or ("startup-resume-" .. require("core.envelope").uuid_lite())
  end
  if resume_id then
    agentic_loop.expect_startup_resume {
      session_id = startup.session_id, producer_id = sessions.producer_id(),
      resume_id = resume_id, request_id = request_id,
    }
  end
  local frontend
  if tui_channel then
    -- What the screen shows while the session opens: a new session or the
    -- one being resumed, when the nefor program asked for one.
    local opening = (startup.session_id or replacement_request_id) and {
      operation = startup.session_id and "resume" or "new", session_id = startup.session_id,
      request_id = request_id, startup = replacement_request_id == nil,
    } or nil
    frontend = require("frontend.example_agent").new {
      model = require("frontend.model").new(cfg, opening),
      -- A clicked web link opens in the system browser.
      open_link = function(url)
        if not url:match("^https?://") then return end
        local ok, err = pcall(nefor.process.spawn, {
          cmd = "/bin/sh", args = { "-c", 'if [ "$(uname -s)" = Darwin ]; then exec open "$1"; else exec xdg-open "$1"; fi', "open-link", url },
          on_stderr = nefor.log.error,
        })
        if not ok then nefor.log.error(tostring(err)) end
      end,
      channel = tui_channel, sessions = sessions,
      provider_peers = provider_peers, tool_gate = TOOL_GATE, inspector = inspector_transport,
      validate_import = conversation_manager.validate_import,
      when_terminal_projection_ready = lead_workflow.when_terminal_projection_ready,
      replacement = replacement_request_id ~= nil,
      startup_mode = startup.mode or "safe",
      expected_opening = { session_id = startup.session_id, producer_id = sessions.producer_id(),
        resume_id = resume_id, request_id = request_id },
      shutdown = shutdown.stop,
    }
  end
  return { request_id = request_id, frontend = frontend }
end

-- The session is open: apply the startup mode and admit the TUI's first
-- prompt, if the nefor program passed one.
local function activate(session_id)
  if shutdown.stopping() then return end
  if tui_channel and not session_id and not resuming and not replacement_request_id then
    local message = "Could not open a new session"
    if not git_startup then return stop_startup({ code = "private_session_open_failed", message = message }, 1) end
    io.stderr:write("nefor: " .. message .. "\n")
    return shutdown.stop(1)
  end
  local envelope = require("core.envelope")
  -- The screen is told the session is open before any prompt is admitted.
  if tui_channel and session_id then
    envelope.emit_as("nefor-tui", nil, chat_protocol.surface_ready {})
  end
  local boot_prompt = session_id and startup.frontend == "tui" and startup.prompt or nil
  if resuming then
    -- A resumed session's prompt goes to the lead directly, which queues it
    -- behind the resume; the replayed screen already shows how the session
    -- got here. Its shared types are declared now, after its saved rows.
    if boot_prompt then agentic_loop.submit(boot_prompt, { submission_id = "request-" .. envelope.uuid_lite() }) end
    declare_types()
    startup_args.apply_mode(startup, agentic_loop)
  else
    -- A new session's prompt is submitted like one the person typed.
    startup_args.apply_mode(startup, agentic_loop)
    if boot_prompt then
      envelope.emit_as("startup", nil, chat_protocol.submitted {
        text = boot_prompt, submission_id = "request-" .. envelope.uuid_lite(),
      })
    end
  end
  if session_id then
    local _, opened_err = fixture("session-open", {
      session_id = session_id, module_roots = MAG_MODULE_ROOTS, gate = TOOL_GATE,
      basic_tools = FILE_SOURCE, agentic_loop = agentic_loop,
    })
    if opened_err then
      io.stderr:write("nefor: example fixture failed: " .. tostring(opened_err.message):gsub("%c", " ") .. "\n")
      shutdown.stop(1)
    end
  end
end

-- How a session opens, new (saved_id is nil) or saved:
--   1. The frontend is set up and started.
--   2. A saved session's rows are published, then every actor starts, so a
--      resumed session's actors read those rows as their past.
--   3. Once the live Git instruction scope is known, a new session opens (a
--      saved one is released), and it is activated.
local function open_session(saved_id)
  local opening, opening_err = prepare_frontend()
  if opening_err then return stop_startup(opening_err) end
  if opening.frontend then opening.frontend.start() end
  local _, fixture_err = fixture("session-opening", {
    session_id = saved_id, producer_id = sessions.producer_id(),
    request_id = opening.request_id, resume_id = resume_id,
    sessions_root = settings.sessions_root, current_session_id = sessions.current_id,
    agentic_loop = agentic_loop, basic_tools = FILE_SOURCE,
  })
  if fixture_err then return stop_startup(fixture_err) end

  local session_id, release, discard
  if saved_id then
    local saved_count
    session_id, saved_count = sessions.init_import(saved_id, opening.request_id, resume_id,
      conversation_manager.validate_import, opening.frontend and opening.frontend.prepare_import,
      function(release_import, abort) release, discard = release_import, abort end)
    if saved_count then
      nefor.bus.set_resumed_predicate(function(position) return position <= saved_count end)
    end
  end
  start_actors()

  local function open()
    if shutdown.stopping() then return end
    if saved_id then
      if release then release() end
    elseif opening.frontend then
      session_id = sessions.init_import(nil, opening.request_id, nil,
        conversation_manager.validate_import, opening.frontend.prepare_import)
    else
      session_id = sessions.init(nil, opening.request_id)
    end
    activate(session_id)
  end
  if git_startup then git_startup.then_activate(open, discard) else open() end
end

open_session(startup.session_id)
