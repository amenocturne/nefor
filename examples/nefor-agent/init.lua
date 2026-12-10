-- Example agent: a local mock by default, with optional live providers.
-- The lead runs a persistent MAG workflow; tools go through the permission
-- gate. The same lead and session journal serve the TUI and headless CLI.
--
-- How a turn runs:
--   TUI or CLI -> persistent lead graph -> selected provider
--                           |
--                           +-> permission gate -> tool source
--   The journal records live traffic; the conversation manager supplies the
--   facts the next turn needs. Resume rebuilds the conversation, not a run.
--
-- Start here for provider declarations and approval choices. Package pins
-- are in config/packages.lua. Both frontends select config/defaults.lua and
-- resolve machine-local choices from config/local.lua without sharing startup.
-- The lead graph is in agentic-loop/lead.mag; MAG authoring settings are below.
--
-- Startup: resolve packages and binaries -> build actors -> publish saved
-- rows on resume -> start live peers -> activate the session -> admit the
-- first prompt. The CLI submits once and exits after
-- request completion and journal flush. The TUI is the nefor program's: it
-- reaches this config over a private channel, and uses the same session and
-- lead actors as the CLI. Every launch waits for the live Git instruction
-- scope before activating the session or admitting a prompt.

local EXAMPLE_ROOT = NEFOR_CONFIG_DIR or "."
local argv = nefor.runtime.argv

-- The wrapper reserves bare --help on the run argv from terminal startup.
-- This is config help, independent of the wrapper's own `nefor --help`.
for _, arg in ipairs(argv) do
  if arg == "--help" then
    io.stdout:write(dofile(EXAMPLE_ROOT .. "/config/usage.lua"))
    io.stdout:flush()
    return nefor.engine.exit(0)
  end
end

local startup
local lead_workflow

-- Where packages come from (config/packages.lua). A package listed here is
-- installed from that local directory, as it is, instead of its pinned
-- remote. NEFOR_DEV_DIR names a nefor checkout to develop against; every
-- other package stays pinned. A repository fixture (config/fixture.lua) can
-- name more local directories.
local function env_path(name)
  local value = os.getenv(name)
  if value ~= "" then return value end
end
local PACKAGE_CHECKOUTS = dofile(EXAMPLE_ROOT .. "/config/fixture.lua").run("package-checkouts", {
  nefor = env_path("NEFOR_DEV_DIR"),
})

-- Defer duplicate MAG tool-feedback snapshots only when the current session
-- writer can prove it saved the feedback. Set NEFOR_DEFER_STOCK_TOOL_FEEDBACK=0
-- to write every snapshot eagerly. The standalone MAG kernel reads the same switch.
local feedback_deferral_override = os.getenv("NEFOR_DEFER_STOCK_TOOL_FEEDBACK")
local runtime_settings = {
  defer_stock_tool_feedback = feedback_deferral_override == nil or feedback_deferral_override == "1",
  cli_ready_timeout_ms = tonumber(os.getenv("NEFOR_STARTUP_TIMEOUT_MS")) or 10000,
}

-- Provider settings. Mock is always available; the other actors start only
-- when selected as the default or explicitly enabled.
local function configured_providers(cfg, usage_ids)
  local options = cfg.local_options
  local function enabled(name, env_name)
    local v = os.getenv(env_name)
    return cfg.default_provider == name or options[name]
      or v == "1" or v == "true" or v == "TRUE" or v == "yes" or v == "YES"
  end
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

  local providers = {
    {
      kind        = "mock",
      name        = "mock-plugin",
      -- The interactive demo behavior; relative paths resolve against the
      -- example root. NEFOR_MOCK_PROVIDER_SCRIPT selects another behavior
      -- script, e.g. a test's own scenario.
      mock_script = os.getenv("NEFOR_MOCK_PROVIDER_SCRIPT") or "mock-provider/init.lua",
    },
  }

  if enabled("chatgpt", "NEFOR_ENABLE_CHATGPT") then
    providers[#providers + 1] = {
      kind = "chatgpt",
      name = "chatgpt",
      usage = {
        subscribe = {
          subscription_id = "example-statusline",
          usage_ids = { usage_ids.chatgpt, usage_ids.openrouter },
        },
        exposures = {
          { usage_id = usage_ids.chatgpt, initial = { kind = "unknown" } },
        },
        subscription = {
          usage_id = usage_ids.chatgpt,
          request_kind = "chatgpt.usage.requested",
          updated_kind = "chatgpt.usage.updated",
          error_kind = "chatgpt.usage.error",
          extract = function(snapshot)
            local windows = {}
            for _, entry in ipairs({
              { key = "primary_window", id = "primary" },
              { key = "secondary_window", id = "secondary" },
            }) do
              local window = snapshot.rate_limit and snapshot.rate_limit[entry.key]
              if type(window) == "table" then
                windows[#windows + 1] = { id = entry.id,
                  used_percent = window.used_percent,
                  window_seconds = window.limit_window_seconds,
                  reset_at = window.reset_at }
              end
            end
            return { kind = "subscription", plan = snapshot.plan_type,
              windows = windows, credits = snapshot.credits }
          end,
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
      extra_args = {},
      -- The provider reads OPENAI_PROVIDER_API_KEY; set it to the OpenRouter key
      -- when this instance is enabled.
      request_additions = { usage = { include = true } }, -- OpenRouter cost opt-in
      usage = {
        subscribe = {
          subscription_id = "example-statusline",
          usage_ids = { usage_ids.chatgpt, usage_ids.openrouter },
        },
        exposures = {
          { usage_id = usage_ids.openrouter, initial = { kind = "unknown" } },
        },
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
      extra_args   = {},
    }
  end
  return providers
end

-- Approval choices for command tools and workflow actions. Commands have no
-- pre-classifier exceptions. Both worktree operations are assessed as unsure;
-- the gate still applies the current mode and caller's policy.
local approval_settings = {
  command_fastpaths = {},
  -- How long one command classification may take before it counts as
  -- failed (the classifier is a local process; `da --ml` loads a model).
  classifier_timeout_ms = 5000,
  -- Writes are assessed against the actual working directory and these
  -- additional, physically resolved directories (none in the stock example).
  additional_write_folders = {},
  worktree = {
    decide_create = { "unsure", "it creates a Git worktree and a branch" },
    decide_open = { "unsure", "it opens a Git worktree outside the session" },
  },
  -- Take command action context from the action's explicit cwd.
  command_context = { folders = { { from = "cwd", arg = "cwd" } } },
}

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

-- The wrapper prepends its private socket argument to the ordinary run argv.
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

-- Resolve the Nefor runtime and command classifier (config/packages.lua).
local host = dofile(EXAMPLE_ROOT .. "/config/package-host.lua")
local specs = dofile(EXAMPLE_ROOT .. "/config/packages.lua")(PACKAGE_CHECKOUTS)

-- The engine and the nefor package run at the same commit: the pinned one,
-- or a local checkout's own.
local commit, advice
local nefor_checkout = specs.nefor.path
if nefor_checkout then
  local head, head_err = host.head(nefor_checkout)
  if not head then
    return stop_startup { code = "package_checkout", message = ("%s is not a Git checkout of nefor (%s). "
      .. "Point NEFOR_DEV_DIR at a nefor checkout, or unset it to use the pinned package."):format(nefor_checkout, head_err) }
  end
  commit, advice = head, "Rebuild the engine from " .. nefor_checkout .. "."
else
  commit, advice = specs.nefor.pin.value, "Install the matching engine and example agent together."
  if not commit then
    return stop_startup { code = "package_pin_missing", message = "Set NEFOR_DEV_DIR to the checkout or install a stamped example." }
  end
end
local version = nefor.engine.version()
local built_at = version:match("%-g(%x+)$") or version:match("^(%x+)$")
if not built_at or (#built_at ~= 40 and #built_at ~= 64) then
  local detail = nefor_checkout and (". Rebuild the engine from the Git checkout at " .. nefor_checkout .. " to stamp its commit.")
    or ("; nefor package commit " .. commit .. ". Install a commit-stamped engine and its matching example agent together.")
  return stop_startup { code = "engine_commit_missing", message = "Engine " .. version .. " has no exact build commit" .. detail }
end
if built_at ~= commit then
  return stop_startup { code = "engine_and_package_differ",
    message = ("Engine %s; nefor package commit %s. %s"):format(version, commit, advice) }
end

-- Install what is missing and load the packages. Every launch installs a
-- missing package here with git and its build step, and stops with their
-- output if that fails; 'nefor run --prepare-packages' does it ahead of time.
local data = nefor.fs.data_root()
local loader
if nefor_checkout then
  local path = nefor_checkout .. "/package-loader/load.lua"
  local chunk, err = loadfile(path)
  if not chunk then return stop_startup { code = "package_bootstrap", message = err } end
  loader = chunk()
  if type(loader) ~= "function" then
    return stop_startup { code = "package_bootstrap", message = path .. ": expected the loader function" }
  end
else
  local err
  loader, err = host.bootstrap(data .. "/package-loader", specs.nefor.repo, commit)
  if not loader then return stop_startup { code = "package_bootstrap", message = err } end
end
local packages, package_err = loader(data .. "/packages", { specs.nefor, specs.da }, host)
if package_err then return stop_startup(package_err) end
if not packages then
  return stop_startup { code = "package_bootstrap", message = "Package loader returned no packages or error." }
end
local runtime, classifier = table.unpack(packages)
if not runtime or not classifier then
  local missing = not runtime and "nefor" or "da"
  return stop_startup { code = "package_bootstrap", message = "Required example package missing: " .. missing }
end
if prepare_packages then return nefor.engine.exit(0) end
-- Do not block the Lua owner on subprocesses after package installation.
nefor.engine.refuse_sync_processes()
local exposed, expose_err = host.expose(EXAMPLE_ROOT, runtime)
if not exposed then return stop_startup(expose_err) end
local startup_args = require("libs.startup")
local options, parse_err = startup_args.parse(argv)
if parse_err then return stop_startup(parse_err) end
startup = options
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
local defaults = require("config.defaults")
local cfg, config_err = require("config.preferences").resolve(defaults)
if config_err then return stop_startup(config_err, 1) end
local provider_settings = configured_providers(cfg, defaults.usage_ids)
for _, provider in ipairs(cfg.extra_providers or {}) do provider_settings[#provider_settings + 1] = provider end
local classifier_args = require("config.classifier")
local LUA_ROOT = runtime.roots.lua
local function bin(name)
  local root, remedy
  if specs.executable_layout == "user-install" then
    local home = os.getenv("HOME")
    if not home or home:sub(1, 1) ~= "/" then
      return nil, { code = "nefor_executable_root", message = "The user install needs an absolute HOME to locate its installed plugins." }
    end
    root, remedy = home .. "/.local/share/nefor/bin", "Reinstall the matching engine and plugins with 'just install'."
  elseif specs.executable_layout == "distribution" then
    -- A distribution ships its plugins beside the engine executable.
    local engine, err = nefor.engine.executable()
    root = engine and engine:match("^(.*)/[^/]+$")
    if not root then
      return nil, { code = "nefor_executable_root", message = "Cannot locate shipped plugins from the running engine: " .. (err or engine or "path unavailable") .. "." }
    end
    remedy = "Reinstall the matching engine and its shipped plugins together."
  else
    return nil, { code = "nefor_executable_root", message = "Unknown Nefor executable layout: " .. tostring(specs.executable_layout) }
  end
  local path = root .. "/" .. name
  if not nefor.fs.is_executable(path) then
    return nil, { code = "nefor_executable_missing", message = "Missing or non-executable Nefor binary " .. path .. ". " .. remedy }
  end
  return path
end

-- Resolve only the processes this configuration will start, before any actor
-- is registered or spawned. In particular, a missing provider is a startup error.
local provider_bins = { mock = "mock-plugin", openai = "openai-provider", chatgpt = "chatgpt-provider" }
local required = { "tool-gate", "basic-tools", "git-worktree", "mag-plugin" }
for _, p in ipairs(provider_settings) do
  local name = provider_bins[p.kind]
  if not name then
    return stop_startup({
      code = "unknown_provider_kind",
      message = "examples/nefor-agent/init.lua: unknown provider kind: " .. tostring(p.kind),
    }, 1)
  end
  required[#required + 1] = name
end
local executables = {}
for _, name in ipairs(required) do
  local path, err = bin(name)
  if err then return stop_startup(err) end
  executables[name] = path
end

-- Composition settings shared by more than one actor.
local tool_settings = {
  gate = "tool-gate",
  basic_tools = "basic-tools",
  git_worktree = "git-worktree",
  skills_folders = cfg.local_options.skills_folders or { ".claude/skills", ".codex/skills", ".nefor/skills" },
}
local lead_settings = {
  -- The old loop ignored empty default-provider values and retained Ollama.
  provider = type(cfg.default_provider) == "string" and cfg.default_provider ~= ""
    and cfg.default_provider or "ollama",
  login_message = "Sign in to the ChatGPT provider before retrying this request.",
  source_dir = EXAMPLE_ROOT,
  entry = "agentic-loop/lead.mag",
}
local SHELL_CLASSIFIER = classifier.roots.bin .. "/da"

-- MAG authoring settings shared by the lead and its workflow workers.
local MAG_PACKAGE_ROOT = runtime.roots.mag
local mag_module_roots = {
  { name = "nefor-mag", path = MAG_PACKAGE_ROOT .. "/lib" },
  { name = "config", path = EXAMPLE_ROOT .. "/mag/lib" },
}
-- The compiler and the authoring prompt use the same ordered roots.
local MAG_MODULE_ROOTS = {}
for i, root in ipairs(mag_module_roots) do MAG_MODULE_ROOTS[i] = root.path end
local MAG_PROJECT_BUILD = { cache_dir = nefor.fs.data_root() .. "/mag/cache" }
local mag_authoring = {
  reasoner_intro = [[# Reasoner mental model

A reasoner has the typed shape `Context -> Context`. Agents, deterministic
commands, human decisions, and complete workflows can all be reasoners. A graph
of reasoners is itself a reasoner: package a complicated subgraph behind typed
inputs and outputs, bind it once, and compose it as a node in a larger graph. In
Nefor, nodes can represent reasoners; MAG itself only manipulates values defined
by libraries and knows neither concept.]],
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
  -- Embedded: what every workflow is written against (this configuration's
  -- agent module, the data types agents and commands exchange, and the shell
  -- script step). Listed with
  -- their path only: the modules a task may or may not need.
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
  toolsets = {
    manifest = EXAMPLE_ROOT .. "/mag/lib/nefor/toolsets.json",
    names = {
      { key = "read_only", name = "nefor.read_only_tools" },
      { key = "general", name = "nefor.general_tools" },
      { key = "lead", name = "lead", ambient = false },
    },
  },
}

local sessions_root = os.getenv("NEFOR_SESSIONS_DIR")
if sessions_root == nil or sessions_root == "" then
  sessions_root = nefor.fs.data_root() .. "/sessions"
end
local instruction_cwd = nefor.engine.cwd()
-- Build the session actors and their replay dependencies.
local chat_protocol = require("nefor.chat_protocol")
local session_protocol = require("nefor.session_protocol")
local ncp            = require("core.ncp")
ncp.set_protocol_name("nefor-agent")
local actor          = require("core.actor")
-- A repository fixture can observe how the composition builds its actors,
-- at the named phases below. Stock startup has no fixture.
local function fixture(phase, value)
  local ok, result = pcall(require("config.fixture").run, phase, value)
  if not ok then return nil, { code = "example_fixture_failed", message = tostring(result) } end
  return result
end
local _, composition_fixture_err = fixture("composition-start")
if composition_fixture_err then return stop_startup(composition_fixture_err) end
local sessions_factory = require("libs.sessions")
local conversation_manager = require("libs.conversation-manager.runtime")
local provider_peers = {}
local resuming = startup.session_id ~= nil
local tui_channel = startup.frontend == "tui" and private_channel or nil
local import_opening = tui_channel ~= nil or resuming
local observe_mag_writer_row
local sessions, sessions_err = sessions_factory.new {
  root = sessions_root,
  allow_empty_handoff = tui_channel ~= nil,
  observe_flushed_tool_row = runtime_settings.defer_stock_tool_feedback and function(receipt)
    if observe_mag_writer_row then observe_mag_writer_row(receipt) end
  end or nil,
}
local resume_id = startup.session_id and sessions_factory.new_resume_id()
if sessions_err then return stop_startup(sessions_err) end
local skills_folders = tool_settings.skills_folders
local skill_tools    = require("skill-tools")
local project_skills, prepare_project_skills = skill_tools.deferred_project_notice(skills_folders, instruction_cwd)
local prompts        = require("config.prompts").load(EXAMPLE_ROOT)

local file_backend
local file_gate
local inspector_transport
local private_tool_transport

function invoke_from_plugin(source, payload)
  ncp.invoke_from_plugin(source, payload)
end

-- Appended to the lead system prompt so the agent knows where it is operating.
local function build_runtime_context()
  local parts = {}

  local cwd = nefor.engine.cwd()
  if cwd then
    parts[#parts + 1] = "## Working directory\n\n`" .. cwd .. "`"
  end

  if #parts == 0 then return "" end
  return "\n\n# Runtime Context\n\n" .. table.concat(parts, "\n\n")
end

mag_authoring.trailing_sections = { build_runtime_context() }
-- A malformed toolsets manifest raises; it stops startup like any other error.
local mag_ok, mag_docs, mag_docs_err = pcall(require("libs.mag-context").new, mag_authoring)
if not mag_ok then return stop_startup { code = "invalid_mag_context", message = tostring(mag_docs) } end
if mag_docs_err then return stop_startup(mag_docs_err) end

local function compose_context(base, opts)
  opts = opts or {}
  local cwd = nefor.engine.cwd()
  local skills = cwd and skill_tools.context(skills_folders, cwd) or ""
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

-- What each agent's model runs with: the person's selection, captured on its
-- own for each run. The example's providers do no automatic compaction.
local function resolve_model_snapshot(current)
  if type(current) ~= "table"
      or type(current.provider) ~= "string" or current.provider == ""
      or type(current.model) ~= "string" or current.model == "" then
    error("current model snapshot requires non-empty provider and model", 0)
  end
  local function resolved()
    local result = {
      provider = current.provider, model = current.model,
      compaction_policy = { kind = "Disabled" },
    }
    if current.reasoning_effort ~= nil then result.reasoning_effort = current.reasoning_effort end
    return result
  end
  local result = resolved()
  result.profiles = { current = resolved() }
  return result
end

local agentic_loop, loop_err = require("libs.agentic-loop").new {
  read_imported = import_opening,
  resume_id = resume_id,
  cancel_workflow_request = function(id, err) return lead_workflow.cancel_request(id, err) end,
  sessions_root = sessions_root,
  current_session_id = sessions.current_id,
  resolve_model_snapshot = resolve_model_snapshot,
  tool_gate        = tool_settings.gate,
  private_read_source = "basic-tools",
  provider         = lead_settings.provider,
  login_message    = lead_settings.login_message,
  model            = cfg.default_model,
  reasoning_effort = cfg.default_reasoning_effort,
  system           = prompts.lead,
  compose_context  = compose_context,
  -- The composition hosts this graph across turns. The graph declares the
  -- lead’s tool scope; each Begin carries the selected model and canonical context.
  lead_program = {
    project_build = MAG_PROJECT_BUILD,
    source_dir = lead_settings.source_dir,
    entry      = lead_settings.entry,
    module_roots = MAG_MODULE_ROOTS,
  },
}
if loop_err then return stop_startup(loop_err) end

local tools = require("libs.compositors.tools")
local model_context_policy = require("libs.model-context-policy")
-- The gate decides routed calls from the caller's approval policy, the tool's
-- own assessment and the permission mode. What a call means is defined by
-- each tool, below where the tools are built; the gate has no per-tool
-- settings except configured route selection and an optional `--deny <tool>`
-- restriction this example agent does not use.
local tool_gate_argv = { executables["tool-gate"] }

-- Tool-validator owns command classification: what running a command means
-- under each approval policy, answered by `da` with that policy's flags (this
-- configuration selects config/classifier.lua). The command tools and
-- `mag-apply` decide from it. Its actor forwards the gate's
-- chat.tool.permission_request to the chat surface as
-- chat.tool.popup_request, so it must be spawned BEFORE tool-gate.
-- Each judgment is an executor-local job. A cancelled approval kills only
-- that job; it does not stop any concurrent judgment.
local validator_options = {
  classifier = SHELL_CLASSIFIER,
  classifier_args = classifier_args,
  command_fastpaths = approval_settings.command_fastpaths,
  submit = require("libs.tool-validator.local-process").submit(nefor.process, approval_settings.classifier_timeout_ms),
}
local validator_ok, tool_validator = pcall(require("libs.tool-validator").build, validator_options)
if not validator_ok then
  return stop_startup { code = "invalid_classifier_settings", message = tostring(tool_validator) }
end
local observe_action_scope
local actions = require("libs.actions.actor").new {
  name = "actions",
  settle_loss = function(peer) return peer == file_backend end,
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
local private_tool_replies = require("libs.compositors.private-tool-replies")
private_tool_transport = private_tool_replies.new {
  source = "basic-tools", now = nefor.engine.now, encode = nefor.json.encode,
  check_frame = nefor.engine.check_frame, try_send = nefor.engine.try_send,
  mint = require("core.envelope").uuid_lite,
}
local basic_tools, basic_tools_err = tools.basic_actor_spec {
  binary = executables["basic-tools"],
  actions = actions,
  gate = tool_settings.gate,
  on_capability_lost = agentic_loop.capability_lost,
  observe_file_dispatch = function(env, done) observe_action_scope(env, done) end,
  max_read_bytes = model_context_policy.item_limit,
  prepared_writes = require("config.write-folders").new(nefor.engine.cwd(), approval_settings.additional_write_folders),
  ordered_file_approval = true,
  private_ordered_read_replies = true,
  private_file_result_transport = private_tool_transport,
  publish_private_file_failure = function(id) return ncp.report_private_tool_terminal_failure("mag", id) end,
}
if basic_tools_err then return stop_startup(basic_tools_err) end
file_backend = basic_tools.name
file_gate = tool_settings.gate
tool_gate_argv[#tool_gate_argv + 1] = "--file-tool-source"
tool_gate_argv[#tool_gate_argv + 1] = file_backend
dispatch = require("config.file-approval-route").new {
  gate = file_gate, file_source = file_backend, graph_host = "mag",
  conversation_reader = "conversation-manager", screen = "nefor-tui",
}

-- Build the approval decision before spawning; the gate's first hello can
-- trigger workflow tool advertisement immediately.
local review = require("libs.git-worktree").review(approval_settings.worktree)
review["shell.script"] = function(policy, args) return tool_validator.classify_command(policy, args.script) end
review["process.exec"] = function(policy, args) return tool_validator.classify_argv(policy, args.argv) end
local workflow_err
lead_workflow, workflow_err = require("libs.lead-workflow").new {
  tool_gate = tool_settings.gate,
  ordered_gate_loss = true,
  async_assessment = true,
  sessions_root = sessions_root,
  current_session_id = sessions.current_id,
  project_build = MAG_PROJECT_BUILD,
  dependency_module_roots = MAG_MODULE_ROOTS,
  compose_context = compose_context,
  agent_system = prompts.worker,
  agentic_loop = agentic_loop,
  resolve_model_snapshot = function() return resolve_model_snapshot(agentic_loop.model_snapshot()) end,
  decide_capability = function(operation, policy, args)
    return assert(review[operation], "No action review for " .. tostring(operation))(policy, args)
  end,
}
if workflow_err then return stop_startup(workflow_err) end

local read_tools, read_tools_err = skill_tools.build(skills_folders, tool_settings.gate, instruction_cwd,
  model_context_policy.item_limit)
if read_tools_err then return stop_startup(read_tools_err) end
local gate_spec, gate_err = tools.gate_spec(tool_settings.gate, tool_gate_argv, {
  instruction_cwd = instruction_cwd,
  instruction_actions = "actions",
  publish_action_scope = project_skills ~= nil,
  action_contexts = {
    { name = "shell.script", context = approval_settings.command_context },
    { name = "process.exec", context = approval_settings.command_context },
  },
})
if gate_err then return stop_startup(gate_err) end
observe_action_scope = gate_spec.observe_action_scope

local conversation_service = require("libs.conversation-manager.service").new()
local provider_specs = {}
local provider = require("libs.compositors.provider")
local function selected_provider()
  return agentic_loop.model_snapshot().provider
end
for _, p in ipairs(provider_settings) do
  provider_peers[p.name] = true
  if p.kind == "mock" then
    -- mock-plugin speaks the same wire protocol as the openai-provider
    -- binary, so the same actor spec works — only the binary differs. The
    -- script's behavior builds on libs.mock-provider from this lua/ tree.
    local mock_script = p.mock_script:sub(1, 1) == "/" and p.mock_script
      or (EXAMPLE_ROOT .. "/" .. p.mock_script)
    local spec, err = provider.spawn_spec(
      p.name,
      {
        executables["mock-plugin"],
        "--script", mock_script,
        "--lua-root", LUA_ROOT,
      },
      {
        translator = require("openai-provider").translator,
        selected_provider = selected_provider,
        derive_transport_retry_notices = true,
        own_history = true, import_opening = import_opening and resume_id,
        project_skill_notice = project_skills,
      }
    )
    if err then return stop_startup(err) end
    provider_specs[#provider_specs + 1] = spec
  elseif p.kind == "openai" then
    local provider_command = require("config.provider-command").openai(
      executables["openai-provider"], p)
    local spec, err = provider.spawn_spec(
      p.name,
      provider_command,
      {
        translator = require("openai-provider").translator,
        static_token = p.static_token,
        selected_provider = selected_provider,
        derive_transport_retry_notices = true,
        own_history = true, import_opening = import_opening and resume_id,
        project_skill_notice = project_skills,
        request_additions = p.request_additions,
        usage = p.usage,
      }
    )
    if err then return stop_startup(err) end
    provider_specs[#provider_specs + 1] = spec
  elseif p.kind == "chatgpt" then
    -- No `--model` flag: chatgpt-provider fetches its model list from
    -- the backend at runtime; the user picks via `/model` in chat.
    local provider_command = require("config.provider-command").chatgpt(
      executables["chatgpt-provider"], p)
    local spec, err = provider.spawn_spec(
      p.name,
      provider_command,
      {
        translator = require("chatgpt-provider").translator,
        tool_gate = tool_settings.gate,
        selected_provider = selected_provider,
        derive_transport_retry_notices = true,
        own_history = true, import_opening = import_opening and resume_id,
        project_skill_notice = project_skills,
        usage = p.usage,
      }
    )
    if err then return stop_startup(err) end
    provider_specs[#provider_specs + 1] = spec
  end
end

-- mag: the MAG actor-kernel runtime — the only execution path; every
-- run (the persistent lead graph and its dispatched child runs) executes
-- here. It uses the canonical wire shape. Binary is `mag-plugin` (the `mag` binary is
-- nefor-mag's compiler CLI); bus identity is `mag`.
-- The plugin ships and loads its own kernel (`plugins/mag/lua/mag-kernel`),
-- resolved off `--lua-root`'s parent (the nefor package) — the config no longer
-- carries a kernel copy. Pass `--kernel <path>` only to override it.
-- `--tool-gate` threads the composition-owned gate identity (the same name
-- tools.gate_spec below spawns the gate under): the plugin rewrites the
-- kernel's tool-class capability invokes onto `<gate>.tool.invoke`, and the
-- composition layer — not the plugin — owns cross-plugin names.
-- `--lua-root` threads the bootstrap-resolved shared Lua tree (LUA_ROOT
-- above) into the plugin's embedded VM so the kernel resolves both its own
-- tree and the shared libs (`output-persistence`) regardless of where the
-- config dir lives — installed configs carry no `lua/` tree of their own.
local settlement_ingress = require("libs.conversation-manager.settlement-ingress").new {
  now = nefor.engine.now, encode = nefor.json.encode, try_send = nefor.engine.try_send,
  mint = require("core.envelope").uuid_lite,
}
inspector_transport = startup.frontend == "tui" and require("libs.conversation-manager.inspector-transport").new {
  now = nefor.engine.now, encode = nefor.json.encode, try_send = nefor.engine.try_send,
  check_frame = nefor.engine.check_frame, mint = require("core.envelope").uuid_lite,
} or nil
local mag = actor.identity_spec("mag", {
  executables["mag-plugin"],
  "--tool-gate", tool_settings.gate,
  "--actions", actions.name,
  "--file-tool-source", file_backend,
  "--lua-root", LUA_ROOT,
  "--data-root=" .. nefor.fs.data_root(),
  "--sessions-root", sessions_root,
})

local capture_writer_context_read
local publish_from_mag = mag.from_plugin
mag.from_plugin = function(envs)
  for _, env in ipairs(envs) do
    if env.body.kind == "conversation.context.request" and env.body.writer_event_ids ~= nil then
      if capture_writer_context_read then capture_writer_context_read(env) end
      local forwarded, request = {}, {}
      for key, value in pairs(env) do forwarded[key] = value end
      for key, value in pairs(env.body) do if key ~= "writer_event_ids" then request[key] = value end end
      forwarded.body = request
      env = forwarded
    end
    if not settlement_ingress.publish(env) then publish_from_mag({ env }) end
  end
end

-- MAG reads the manager's validated events and the provider's context
-- inclusion attestations. Keep the rest of the provider operation exchange
-- on the bus without enqueueing it for MAG.
local provider_protocol = require("nefor.provider_protocol")
local provider_messages_not_for_mag = {
  [provider_protocol.invoke_requested.kind] = true,
  [provider_protocol.cancel_requested.kind] = true,
  [provider_protocol.generate.kind] = true,
  [provider_protocol.cancel.kind] = true,
  [provider_protocol.event_reported.kind] = true,
  [provider_protocol.invoke_rejected.kind] = true,
  [provider_protocol.cancel_rejected.kind] = true,
  [provider_protocol.event_rejected.kind] = true,
  [provider_protocol.context_usage.kind] = true,
}
-- Optional writer evidence shares an already-required native frame. Never
-- enqueue a second frame or retry a required frame merely to give evidence.
local writer_opened_kind = "conversation.feedback_writer.opened"
local writer_flushed_kind = "conversation.feedback_writer.flushed"
local receipt_limit = 256
local receipt_opening, receipt_cursor = nil, 1
local writer_receipts, receipt_ring = {}, {}
local writer_reads, read_ring, read_cursor = {}, {}, 1
capture_writer_context_read = function(env)
  local b = env.body
  local opening_id, session_id = sessions.writer_opening(), sessions.current_id()
  if not runtime_settings.defer_stock_tool_feedback or env.from ~= "mag" or not opening_id or not session_id
      or type(b.request_id) ~= "string" or #b.request_id > 512
      or type(b.conversation_id) ~= "string" or #b.conversation_id > 512
      or type(b.writer_event_ids) ~= "table" or #b.writer_event_ids == 0 or #b.writer_event_ids > 64 then return end
  local ids = {}
  for _, id in ipairs(b.writer_event_ids) do
    if type(id) ~= "string" or id == "" or #id > 512 then return end
    ids[#ids + 1] = id
  end
  local previous = read_ring[read_cursor]
  if previous and writer_reads[previous.request_id] == previous then writer_reads[previous.request_id] = nil end
  local read = { request_id = b.request_id, conversation_id = b.conversation_id,
    opening_id = opening_id, session_id = session_id, ids = ids }
  read_ring[read_cursor], writer_reads[b.request_id] = read, read
  read_cursor = read_cursor % 32 + 1
end
observe_mag_writer_row = function(receipt)
  -- This is a bounded hints mailbox, not history. Never hold large custom
  -- identifiers solely to give optional evidence.
  if type(receipt.event_id) ~= "string" or #receipt.event_id > 512
      or type(receipt.conversation_id) ~= "string" or #receipt.conversation_id > 512 then return end
  if receipt.opening_id ~= receipt_opening then
    receipt_opening, receipt_cursor = receipt.opening_id, 1
    writer_receipts, receipt_ring = {}, {}
  end
  local previous = receipt_ring[receipt_cursor]
  if previous and writer_receipts[previous.event_id] == previous then
    writer_receipts[previous.event_id] = nil
  end
  receipt_ring[receipt_cursor] = receipt
  receipt_cursor = receipt_cursor % receipt_limit + 1
  writer_receipts[receipt.event_id] = receipt
end
local function patch_writer_metadata(env)
  local body = env.body
  local opening_id, evidence
  if runtime_settings.defer_stock_tool_feedback then
    if env.session_control == session_protocol.session_start.kind and body.kind == session_protocol.session_start.kind then
      opening_id = body.writer_opening_id
    elseif env.original_broadcast_step and env.from == "conversation-manager"
        and body.kind == "conversation.context.snapshot" and type(body.conversation_id) == "string" then
      local read = writer_reads[body.request_id]
      if read and read.conversation_id == body.conversation_id then
        writer_reads[body.request_id] = nil
        if body.found == true and read.opening_id == sessions.writer_opening() then
          local batch = nefor.json.mark_array({})
          for _, id in ipairs(read.ids) do
            local item = writer_receipts[id]
            if item and item.conversation_id == read.conversation_id and item.session_id == read.session_id
                and item.opening_id == read.opening_id then
              batch[#batch + 1] = { event_id = id, sequence = item.sequence,
                session_id = item.session_id, opening_id = item.opening_id }
            end
          end
          if #batch > 0 then evidence = batch end
        end
      end
    end
  end
  if opening_id == body.writer_opening_id and evidence == nil and body.writer_flush_receipts == nil then return env end
  local copy, nested = {}, {}
  for key, value in pairs(env) do copy[key] = value end
  for key, value in pairs(body) do
    if key ~= "writer_opening_id" and key ~= "writer_flush_receipts" then nested[key] = value end
  end
  copy.body = nested
  nested.writer_opening_id = opening_id
  if evidence then
    nested.writer_flush_receipts = evidence
    local ok, fits = pcall(function()
      return nefor.engine.check_frame(nefor.json.encode({ type = copy.type, from = copy.from, ts = copy.ts, body = nested }))
    end)
    nested.writer_flush_receipts = ok and fits and evidence or nil
    if nested.writer_flush_receipts then
      for _, item in ipairs(evidence) do writer_receipts[item.event_id] = nil end
    end
  end
  return copy
end
local deliver_to_mag = mag.to_plugin
local function deliver_ordinary_to_mag(envs)
  local inputs = {}
  for _, env in ipairs(envs) do
    if env.body.kind ~= writer_opened_kind and env.body.kind ~= writer_flushed_kind then
      inputs[#inputs + 1] = patch_writer_metadata(env)
    end
  end
  deliver_to_mag(inputs)
end
mag.to_plugin = private_tool_replies.mag_egress {
  transport = private_tool_transport, error_kind = nefor.engine.error_kind,
  ordinary = deliver_ordinary_to_mag, deliver = function(...) return nefor.engine.deliver(...) end,
  not_for_mag = provider_messages_not_for_mag,
}

-- Validate the actual gate sources before installing actors or activating a
-- session. In particular provider aliases use their translator's own source.
local sources = { basic_tools.source, read_tools.source, lead_workflow.source }
for _, spec in ipairs(provider_specs) do
  if spec.source then sources[#sources + 1] = spec.source end
end
local tool_readiness, membership_err = require("libs.tool").validate_toolsets(mag_docs.selected_toolsets, sources)
if membership_err then return stop_startup(membership_err) end

local conversation_reader = conversation_manager.build({
  service = conversation_service,
  read_imported = import_opening,
  resume_id = resume_id,
  settlement_ingress = settlement_ingress,
  inspector_transport = inspector_transport,
  private_tool_result_lookup_only = true,
})

local function declare_types()
  require("libs.generic-provider").declare()
  require("libs.generic-tool").declare()
end
-- Start the journal and conversation reader first. Preserve the declaration
-- and install steps at their original positions; they register or emit events.
local startup_actors = {
  { actors = { sessions, conversation_reader } },
  { before = function() if not resuming then declare_types() end end },
  { before = agentic_loop.install, actors = { agentic_loop } },
  { actors = provider_specs },
  { actors = { mag } },
  { before = lead_workflow.install },
  { actors = { lead_workflow } },
  { actors = { read_tools } },
  { actors = { tool_validator } },
  { actors = { gate_spec } },
  { actors = { actions } },
  { actors = { git_worktree_tools } },
  { actors = { basic_tools } },
}

local shutdown = require("config.shutdown").new {
  graph_host = mag.name,
  stop_actors = function(done)
    agentic_loop.cancel_all()
    lead_workflow.interrupt_active_runs()
    -- Let the ordinary bus forward those requests before closing stdin.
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

local git_startup, cli_startup_failure, cli_process_exit, cli_interrupt

-- The Lua owner calls this after the child's final output has folded. Dependency
-- notices name what the receiver lost, not how the process stopped.
function on_process_observation(observation)
  local peer = observation.peer
  basic_tools.dependency_lost(peer)
  actions.on_process_observation(observation)
  lead_workflow.on_process_observation(observation)
  for _, spec in ipairs(provider_specs) do spec.on_process_observation(observation) end

  if peer == file_backend or peer == file_gate then
    ncp.deliver_event("mag", { kind = "mag.tool_dependency_lost", dependency = peer })
  end
  if peer == file_backend then
    -- Keep the notice behind gate inputs held for instruction discovery.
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
    elseif peer ~= file_backend and peer ~= file_gate then
      shutdown.exited(peer)
      shutdown.stop(outcome.kind == "clean_exit" and 0 or 1)
    end
  end
  shutdown.exited(peer)
end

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
if not resuming then start_actors() end

-- Register observers before activation, but don't connect the TUI until the
-- saved prefix is published.
local startup_request_id = replacement_request_id
if prepare_project_skills then
  git_startup = require("frontend.instruction_startup").install {
    peer = tool_settings.git_worktree, prepare = prepare_project_skills,
    resolve = gate_spec.resolve_instruction_scope,
    timeout_ms = startup.frontend == "tui" and runtime_settings.cli_ready_timeout_ms or nil,
    failed = function(message)
      if cli_startup_failure then return cli_startup_failure(message) end
      io.stderr:write("nefor: " .. message:gsub("%c", " ") .. "\n")
      io.stderr:flush()
      shutdown.stop(1)
    end,
  }
end
if startup.frontend == "cli" then
  local readiness = {
    required_plugins = {
      "mag", tool_settings.gate, tool_settings.git_worktree, tool_settings.basic_tools,
    },
    required_provider = function() return agentic_loop.model_snapshot().provider end,
    required_tools = tool_readiness.required_tools,
    tool_gate = tool_settings.gate,
    tool_sources = tool_readiness.tool_sources,
    timeout_ms = runtime_settings.cli_ready_timeout_ms,
    before_timeout = git_startup and git_startup.timeout,
  }
  local cli_err
  startup_request_id, cli_err, cli_startup_failure, cli_process_exit, cli_interrupt = require("libs.cli").start {
    resume_id = resume_id, initial_session_id = startup.session_id, producer_id = sessions.producer_id(),
    is_ready = agentic_loop.is_ready,
    fail_request = agentic_loop.fail_request,
    interrupt_request = agentic_loop.interrupt_request,
    prompt = startup.prompt, format = startup.format, readiness = readiness, shutdown = shutdown.stop,
  }
  if cli_err then return stop_startup(cli_err) end
  if private_channel then
    require("frontend.cli_interrupt").listen(private_channel, cli_interrupt)
  end
end

local boot_prompt = startup.frontend == "tui" and startup.prompt or nil
if startup.frontend == "tui" and startup.session_id ~= nil then
  startup_request_id = startup_request_id or ("startup-resume-" .. require("core.envelope").uuid_lite())
end
if resume_id then
  agentic_loop.expect_startup_resume {
    session_id = startup.session_id, producer_id = sessions.producer_id(),
    resume_id = resume_id, request_id = startup_request_id,
  }
end
local frontend
if tui_channel then
  local opening_id = startup.session_id
  local opening = (opening_id or replacement_request_id) and {
    operation = opening_id and "resume" or "new", session_id = opening_id, request_id = startup_request_id,
    startup = replacement_request_id == nil,
  } or nil
  frontend = require("frontend.example_agent").new {
    model = require("frontend.model").new(cfg, opening),
    open_link = function(url)
      if not url:match("^https?://") then return end
      local ok, err = pcall(nefor.process.spawn, {
        cmd = "/bin/sh", args = { "-c", 'if [ "$(uname -s)" = Darwin ]; then exec open "$1"; else exec xdg-open "$1"; fi', "open-link", url },
        on_stderr = nefor.log.error,
      })
      if not ok then nefor.log.error(tostring(err)) end
    end,
    channel = tui_channel, sessions = sessions,
    provider_peers = provider_peers, tool_gate = tool_settings.gate, inspector = inspector_transport,
    validate_import = conversation_manager.validate_import,
    when_terminal_projection_ready = lead_workflow.when_terminal_projection_ready,
    replacement = replacement_request_id ~= nil,
    startup_mode = startup.mode or "safe",
    expected_opening = { session_id = startup.session_id, producer_id = sessions.producer_id(),
      resume_id = resume_id, request_id = startup_request_id },
    shutdown = shutdown.stop,
  }
end

local function activate_startup(active_session)
  if shutdown.stopping() then return end
  if tui_channel and not active_session and not startup.session_id and not replacement_request_id then
    local message = "Could not open a new session"
    if not git_startup then return stop_startup({ code = "private_session_open_failed", message = message }, 1) end
    io.stderr:write("nefor: " .. message .. "\n")
    return shutdown.stop(1)
  end
  if frontend and active_session then
    require("core.envelope").emit_as("nefor-tui", nil, chat_protocol.surface_ready {})
  end
  if active_session and resume_id and boot_prompt ~= nil then
    local envelope = require("core.envelope")
    agentic_loop.submit(boot_prompt, { submission_id = "request-" .. envelope.uuid_lite() })
  end
  if resuming then declare_types() end
  startup_args.apply_mode(startup, agentic_loop)
  if active_session ~= nil and startup.session_id == nil and boot_prompt ~= nil then
    local envelope = require("core.envelope")
    envelope.emit_as("startup", nil, chat_protocol.submitted {
      text = boot_prompt,
      submission_id = "request-" .. envelope.uuid_lite(),
    })
  end
  if active_session ~= nil then
    -- Under the executor the session opens after boot, so this is where a
    -- repository fixture can start driving it.
    local opened_ok, opened_err = pcall(require("config.fixture").run, "session-open", {
      session_id = active_session, module_roots = MAG_MODULE_ROOTS, gate = tool_settings.gate,
      basic_tools = basic_tools.name, agentic_loop = agentic_loop,
    })
    if not opened_ok then
      io.stderr:write("nefor: example fixture failed: " .. tostring(opened_err):gsub("%c", " ") .. "\n")
      shutdown.stop(1)
    end
  end
end

if frontend then frontend.start() end

-- A repository fixture can observe the opening from its first row.
local _, opening_fixture_err = fixture("session-opening", {
  session_id = startup.session_id, producer_id = sessions.producer_id(),
  request_id = startup_request_id, resume_id = resume_id,
  sessions_root = sessions_root, current_session_id = sessions.current_id,
  agentic_loop = agentic_loop, basic_tools = basic_tools.name,
})
if opening_fixture_err then return stop_startup(opening_fixture_err) end
if resuming then
  local release, discard
  local id, saved_count = sessions.init_import(startup.session_id, startup_request_id, resume_id,
    conversation_manager.validate_import, frontend and frontend.prepare_import, function(activate, abort)
      release, discard = activate, abort
    end)
  if saved_count then
    nefor.bus.set_resumed_predicate(function(position) return position <= saved_count end)
  end
  start_actors()
  local function activate_resume()
    if shutdown.stopping() then return end
    if release then release() end
    activate_startup(id)
  end
  if git_startup then git_startup.then_activate(activate_resume, discard) else activate_resume() end
else
  local function open_and_activate()
    if shutdown.stopping() then return end
    local id
    if frontend then
      id = sessions.init_import(nil, startup_request_id, nil, conversation_manager.validate_import, frontend.prepare_import)
    else
      id = sessions.init(nil, startup_request_id)
    end
    activate_startup(id)
  end
  if git_startup then git_startup.then_activate(open_and_activate) else open_and_activate() end
end
