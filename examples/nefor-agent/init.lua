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
-- Startup: resolve packages and binaries -> build actors -> start in
-- startup_actors order -> register frontend observers -> open or restore the
-- session -> admit the first prompt. The CLI submits once and exits after
-- request completion and journal flush. The launcher-managed TUI uses a private
-- connector; the CLI and direct TUI use the same session and lead actors.
-- The standalone route seeds replay during boot but waits for live Git
-- instruction scope before activating the session or admitting a prompt.

-- The executor's role is authoritative, not the presence of a frontend socket.
local private_executor = nefor.engine.standalone_session_finalization == true
-- Package preparation is a separate one-shot launch: it may fetch and build.
local prepare_packages = #nefor.runtime.argv == 1 and nefor.runtime.argv[1] == "--prepare-packages"
if private_executor and not prepare_packages then
  nefor.engine.refuse_sync_processes()
end

local startup
local lead_workflow
local EXAMPLE_ROOT = NEFOR_CONFIG_DIR or "."

-- Defer duplicate MAG tool-feedback snapshots only when the current session
-- writer can prove it saved the feedback. Set NEFOR_DEFER_STOCK_TOOL_FEEDBACK=0
-- to write every snapshot eagerly. The standalone MAG kernel reads the same switch.
local feedback_deferral_override = os.getenv("NEFOR_DEFER_STOCK_TOOL_FEEDBACK")
local runtime_settings = {
  defer_stock_tool_feedback = feedback_deferral_override == nil or feedback_deferral_override == "1",
  cli_ready_timeout_ms = tonumber(os.getenv("NEFOR_STARTUP_TIMEOUT_MS")) or 10000,
  shutdown_grace_ms = 2000,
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
  -- The broker's shutdown sink is installed only after init returns.
  os.exit(status or 2)
end

-- Resolve the pinned Nefor runtime and command classifier.
local host = dofile(EXAMPLE_ROOT .. "/config/package_host.lua")
local specs = dofile(EXAMPLE_ROOT .. "/config/packages.lua")
local dev = os.getenv("NEFOR_DEV_DIR")
if dev == "" then dev = nil end
specs.nefor.dev = dev
local argv = nefor.runtime.argv
local function prepared_error(message)
  return stop_startup { code = "prepared_packages",
    message = message .. ". Run 'nefor run --prepare-packages' for a fresh matching installation." }
end

local commit = specs.nefor.pin.value
if not dev and not commit then
  return stop_startup { code = "package_pin_missing", message = "Set NEFOR_DEV_DIR to the checkout or install a stamped example." }
end
local version = nefor.engine.version()
local built_at = version:match("%-g(%x+)$") or version:match("^(%x+)$")
if not built_at or (#built_at ~= 40 and #built_at ~= 64) then
  local detail = dev and (". Rebuild the engine from the Git checkout at " .. dev .. " to stamp its commit.")
    or ("; nefor package commit " .. commit .. ". Install a commit-stamped engine and its matching example agent together.")
  return stop_startup { code = "engine_commit_missing", message = "Engine " .. version .. " has no exact build commit" .. detail }
end

local advice = "Install the matching engine and example agent together."
if dev then
  local head, head_err = host.head(dev)
  if not head then
    return stop_startup { code = "dev_checkout", message = dev .. ": " .. head_err }
  end
  commit, advice = head, "Rebuild the engine from " .. dev .. "."
end
if built_at ~= commit then
  return stop_startup { code = "engine_and_package_differ",
    message = ("Engine %s; nefor package commit %s. %s"):format(version, commit, advice) }
end

local data = nefor.fs.data_root()
local prepared, selection
-- Installed launches consume prepared packages; a development checkout and
-- package preparation run the loader.
local consume_prepared = private_executor and not dev and not prepare_packages
if consume_prepared or (prepare_packages and not dev) then
  prepared = dofile(EXAMPLE_ROOT .. "/config/prepared_packages.lua")
  selection = prepared.select(data, specs)
end
local runtime, classifier
if consume_prepared then
  local ok, err = prepared.verify(selection, specs)
  if not ok then return prepared_error(err) end
  runtime, classifier = selection.runtime, selection.classifier
else
  if selection then
    if nefor.fs.exists(selection.lock) or nefor.fs.is_symlink(selection.lock) then
      local ok, err = prepared.verify(selection, specs)
      if not ok then return prepared_error(err) end
      os.exit(0)
    end
    -- The ordinary loader reuses directories without verifying them. Never
    -- turn such an unrecorded cache hit into trusted prepared material.
    if nefor.fs.is_dir(selection.runtime.path) or nefor.fs.is_dir(selection.classifier.path) then
      return prepared_error("Existing packages have no prepared lock")
    end
  end
  local loader
  if dev then
    local path = dev .. "/package-loader/load.lua"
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
  runtime, classifier = table.unpack(packages)
  if not runtime or not classifier then
    local missing = not runtime and "nefor" or "da"
    return stop_startup { code = "package_bootstrap", message = "Required example package missing: " .. missing }
  end
  if prepare_packages then
    if selection then
      if runtime.path ~= selection.runtime.path or classifier.path ~= selection.classifier.path then
        return prepared_error("The loader selected a different package location")
      end
      local ok, err = prepared.publish(selection, specs)
      if not ok then return prepared_error(err) end
    end
    os.exit(0)
  end
end
local exposed, expose_err = host.expose(EXAMPLE_ROOT, runtime)
if not exposed then return stop_startup(expose_err) end
local startup_args = require("libs.startup")
-- The wrapper prepends its private socket argument to the ordinary run argv.
local private_channel
if argv[1] == "--channel" then
  private_channel = argv[2]
  if not private_channel or private_channel == "" or private_channel:sub(1, 2) == "--" then
    return stop_startup { code = "private_frontend", message = "Missing wrapper channel path" }
  end
  argv = { table.unpack(argv, 3) }
end
local options, parse_err = startup_args.parse(argv)
if parse_err then return stop_startup(parse_err) end
startup = options
-- The executor role, not the frontend channel, is the authority to commit
-- after cutoff: the CLI and the wrapper's TUI both end through it.
local scoped_shutdown = private_executor
local replacement_request_id
if private_channel then
  if startup.frontend ~= "tui" then
    return stop_startup { code = "private_frontend", message = "Wrapper channel requires the TUI frontend" }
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
local NEFOR_ROOT, LUA_ROOT = runtime.path, runtime.roots.lua
local function bin(name)
  local root, remedy
  if dev then
    local target = os.getenv("CARGO_TARGET_DIR")
    if not target or target == "" then target = "target" end
    if target:sub(1, 1) ~= "/" then target = dev .. "/" .. target end
    root, remedy = target .. "/debug", "Build the checkout with 'just run' or 'just run-example'."
  elseif specs.executable_layout == "user-install" then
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
if startup.frontend == "tui" then
  if not private_channel then required[#required + 1] = "nefor-tui" end
end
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
local instruction_cwd = os.getenv("PWD")
if instruction_cwd == nil or instruction_cwd == "" then instruction_cwd = "." end
-- Build the session actors and their replay dependencies.
local engine_protocol = require("nefor.engine_protocol")
local chat_protocol = require("nefor.chat_protocol")
local session_protocol = require("nefor.session_protocol")
local ncp            = require("core.ncp")
local actor          = require("core.actor")
-- A repository fixture can observe how the composition builds its actors.
local composition_ok, composition_err = pcall(require("config.fixture").run, "composition-start")
if not composition_ok then
  return stop_startup { code = "example_fixture_failed", message = tostring(composition_err) }
end
local sessions_factory = require("libs.sessions")
local conversation_manager = require("libs.conversation-manager.runtime")
local direct_tui = startup.frontend == "tui" and not private_channel
local tui_bridge = direct_tui and require("libs.compositors.chat_bridge")
local retry_notice = require("frontend.retry_notice")
local provider_peers = {}
local direct_projection = direct_tui and retry_notice.direct_project(provider_peers)
local route
local receipts
if direct_tui then
  receipts = require("libs.sessions.replay-receipts").new(function(admit)
    local writer = require("libs.conversation-manager.service").new():writer()
    return conversation_manager.prepare_cooperative_step(writer, nefor.engine.now, admit)
  end, tui_bridge.prepare_wires(function(...) return route(...) end, direct_projection))
end
local observe_mag_writer_row
local sessions, sessions_err = sessions_factory.new {
  root = sessions_root,
  allow_empty_handoff = private_channel ~= nil,
  finalize_on_private_shutdown = scoped_shutdown,
  record_action_drain = scoped_shutdown,
  validate_resume = direct_tui and conversation_manager.validate_import or nil,
  replay_receipts = receipts,
  observe_flushed_tool_row = runtime_settings.defer_stock_tool_feedback and function(receipt)
    if observe_mag_writer_row then observe_mag_writer_row(receipt) end
  end or nil,
}
local resume_id = startup.session_id and sessions_factory.new_resume_id()
if sessions_err then return stop_startup(sessions_err) end
local skills_folders = tool_settings.skills_folders
local skill_tools    = require("read-only-tools")
local project_skills, prepare_project_skills
if private_executor then
  instruction_cwd = nefor.engine.cwd()
  project_skills, prepare_project_skills = skill_tools.deferred_project_notice(skills_folders, instruction_cwd)
else
  project_skills = skill_tools.project_notice(skills_folders, nefor.engine.cwd())
end
local prompts        = require("config.prompts").load(EXAMPLE_ROOT)

local file_backend
local file_gate
local lifecycle_hwm = 0
local inspector_transport
local private_tool_transport
local function mag_transport_lost(body)
  return body.plugin == "mag" and (body.kind == engine_protocol.plugin_transport_failed.kind
    or body.kind == engine_protocol.plugin_delivery_lost.kind or body.kind == engine_protocol.plugin_process_terminated.kind)
end
local overflowed = {}

local function dispatch_lifecycle(current_log)
  local tail = #current_log
  for i = lifecycle_hwm + 1, tail do
    local entry = current_log[i]
    -- A saved transport fault or termination cannot affect this process.
    if not entry.historical and entry.origin == "engine" then
      local ok, decoded = pcall(nefor.json.decode, entry.payload)
      local body = ok and type(decoded) == "table" and decoded.body or nil
      if type(body) == "table" then
        if private_tool_transport and decoded.from == "engine" and mag_transport_lost(body) then
          private_tool_transport.close_wire()
        end
        if inspector_transport and body.plugin == "nefor-tui"
            and (body.kind == engine_protocol.plugin_transport_failed.kind
              or body.kind == engine_protocol.plugin_process_terminated.kind) then
          -- The disconnected peer is no longer enumerated for egress.
          inspector_transport.disconnect()
        end
        if body.kind == engine_protocol.plugin_transport_failed.kind and body.phase == "write"
            and type(body.reason) == "table" and body.reason.kind == "queue_overflow"
            and (body.plugin == "mag" or provider_peers[body.plugin]) then
          overflowed[body.plugin] = true
          if startup.frontend == "tui" and body.plugin == "mag" then
            -- Lead-workflow settles requests from the same Engine fact via
            -- its bus subscription. This is presentation, not a run terminal.
            nefor.engine.send(nefor.json.encode({ type = "event", from = "example-agent",
              ts = nefor.engine.now(), body = chat_protocol.error_appended {
                code = "mag_queue_overflow",
                title = "MAG delivery queue overflowed",
                message = "MAG stopped before accepted work settled. Its outcome is unknown.",
              } }), "nefor-tui")
          end
        elseif body.kind == engine_protocol.plugin_process_terminated.kind then
          plugin_process_terminated(body)
        elseif body.kind == engine_protocol.interrupt_requested.kind then
          interrupt_requested(body)
        end
      end
    end
  end
  lifecycle_hwm = tail
end

function invoke_from_plugin(source, payload)
  ncp.invoke_from_plugin(source, payload)
end

-- Ordinary interactive exits tear down immediately; the CLI settles first.
-- After a handled overflow, keep the TUI up to show the settled error.
function plugin_process_terminated(fact)
  if fact.plugin == file_backend or fact.plugin == file_gate then return end
  if overflowed[fact.plugin] then
    overflowed[fact.plugin] = nil
    return
  end
  if startup and startup.frontend == "cli" then return end
  nefor.engine.shutdown {
    code = fact.outcome and fact.outcome.kind == "clean_exit" and 0 or 1,
    reason = "plugin " .. tostring(fact.plugin) .. " terminated",
    grace_ms = runtime_settings.shutdown_grace_ms,
  }
end

function interrupt_requested(_fact)
  if startup and startup.frontend == "cli" then return end
  nefor.engine.shutdown {
    code = 0,
    reason = "external interrupt",
    grace_ms = runtime_settings.shutdown_grace_ms,
  }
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
local mag_docs, mag_docs_err = require("libs.mag-context").new(mag_authoring)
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

local function resolve_model_snapshot(model_selection)
  return require("model-profiles").snapshot(model_selection)
end

local agentic_loop, loop_err = require("libs.agentic-loop").new {
  read_imported = private_channel ~= nil,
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
local validator_options
if private_executor then
  local submit = nefor.engine.classify_private_command
  if type(submit) ~= "function" then return prepared_error("The private classifier client is missing") end
  validator_options = { backend = {
    classify = function(input)
      return coroutine.yield(function(done) return submit(input.policy, input.command, done) end)
    end,
  } }
else
  validator_options = {
    classifier = SHELL_CLASSIFIER,
    classifier_check = function(path) return require("libs.tool-validator.da").verify_version(path, specs.classifier_version) end,
  }
end
validator_options.classifier_args = classifier_args
validator_options.command_fastpaths = approval_settings.command_fastpaths
local validator_ok, tool_validator = pcall(require("libs.tool-validator").build, validator_options)
if not validator_ok then
  return stop_startup { code = "invalid_classifier_settings", message = tostring(tool_validator) }
end
local observe_action_scope
local actions = require("libs.actions.actor").new {
  name = "actions",
  on_drain_terminal = scoped_shutdown and function() return true end or nil,
  drain_peer = scoped_shutdown and function(peer) return peer == file_backend or peer == "git-worktree" end or nil,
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
local function prepared_write_policy(additions)
  return require("config.write-folders").new(nefor.engine.cwd(), additions)
end
local write_policy = {
  prepared_writes = prepared_write_policy(approval_settings.additional_write_folders),
  prepare = prepared_write_policy,
}
local write_fixture_ok, write_fixture_err = pcall(require("config.fixture").run, "file-write-policy", write_policy)
if not write_fixture_ok then
  return stop_startup { code = "example_fixture_failed", message = tostring(write_fixture_err) }
end
local basic_tools, basic_tools_err = tools.basic_actor_spec {
  binary = executables["basic-tools"],
  actions = actions,
  gate = tool_settings.gate,
  on_capability_lost = agentic_loop.capability_lost,
  observe_file_dispatch = function(env, done) observe_action_scope(env, done) end,
  max_read_bytes = model_context_policy.item_limit,
  prepared_writes = write_policy.prepared_writes,
  drain_prepared_writes = scoped_shutdown,
  decide_write = write_policy.decide_write,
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
local file_route = require("config.file-approval-route")
route = retry_notice.route(file_route.predicate(file_gate, file_backend))
dispatch = file_route.dispatch(route, dispatch_lifecycle, receipts)

-- Build the approval decision before spawning; the gate's first hello can
-- trigger workflow tool advertisement immediately.
local review = require("libs.git-worktree").review(approval_settings.worktree)
review["shell.script"] = function(policy, args) return tool_validator.classify_command(policy, args.script) end
review["process.exec"] = function(policy, args) return tool_validator.classify_argv(policy, args.argv) end
local workflow_err
lead_workflow, workflow_err = require("libs.lead-workflow").new {
  tool_gate = tool_settings.gate,
  ordered_gate_loss = true,
  async_assessment = private_executor,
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

local read_tools, read_tools_err = skill_tools.build(skills_folders, tool_settings.gate, instruction_cwd)
if read_tools_err then return stop_startup(read_tools_err) end
local gate_spec, gate_err = tools.gate_spec(tool_settings.gate, tool_gate_argv, {
  instruction_cwd = instruction_cwd,
  instruction_actions = private_executor and "actions" or nil,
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
        own_history = true, import_opening = private_channel and resume_id,
        project_skill_notice = project_skills,
      }
    )
    if err then return stop_startup(err) end
    provider_specs[#provider_specs + 1] = spec
  elseif p.kind == "openai" then
    local provider_command = require("config.provider_command").openai(
      executables["openai-provider"], p)
    local spec, err = provider.spawn_spec(
      p.name,
      provider_command,
      {
        translator = require("openai-provider").translator,
        static_token = p.static_token,
        selected_provider = selected_provider,
        derive_transport_retry_notices = true,
        own_history = true, import_opening = private_channel and resume_id,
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
    local provider_command = require("config.provider_command").chatgpt(
      executables["chatgpt-provider"], p)
    local spec, err = provider.spawn_spec(
      p.name,
      provider_command,
      {
        translator = require("chatgpt-provider").translator,
        tool_gate = tool_settings.gate,
        selected_provider = selected_provider,
        derive_transport_retry_notices = true,
        own_history = true, import_opening = private_channel and resume_id,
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
-- resolved off `--lua-root`'s parent (NEFOR_ROOT) — the config no longer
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
if scoped_shutdown then mag = require("libs.compositors.mag").settle_runs_at_cutoff(mag) end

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
  if runtime_settings.defer_stock_tool_feedback and not env.replay then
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
  mag_transport_lost = mag_transport_lost, not_for_mag = provider_messages_not_for_mag,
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
  replay_receipts = receipts,
  read_imported = private_channel ~= nil,
  resume_id = resume_id,
  settlement_ingress = settlement_ingress,
  inspector_transport = inspector_transport,
  private_tool_result_lookup_only = true,
})

local function declare_types()
  require("libs.generic-provider").declare()
  require("libs.generic-tool").declare()
end
-- Private resume must seed the empty bus before these live registrations.
local import_before_declarations = private_channel and startup.session_id ~= nil

local local_frontend_actors = {}
if direct_tui then
  local_frontend_actors[1] = tui_bridge.spawn_spec({
    executables["nefor-tui"],
    "--script", EXAMPLE_ROOT .. "/chat/init.lua",
    -- Thread the composition's resolved lua/ tree explicitly (same contract
    -- as mag's --lua-root). The chat script's env-based fallbacks can
    -- otherwise resolve a different tree than the one this init picked.
    "--lua-root", NEFOR_ROOT .. "/lua",
  }, inspector_transport, receipts, direct_projection)
end

-- Start the journal and conversation reader first. Preserve the declaration
-- and install steps at their original positions; they register or emit events.
local startup_actors = {
  { actors = { sessions, conversation_reader } },
  { before = function() if not import_before_declarations then declare_types() end end },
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
  { actors = local_frontend_actors },
}

local fixture_ok, fixture_error = pcall(require("config.fixture").run, "actor-start", startup_actors)
if not fixture_ok then
  return stop_startup { code = "example_fixture_failed", message = tostring(fixture_error) }
end
actor.install()
for _, step in ipairs(startup_actors) do
  if step.before then step.before() end
  for _, spec in ipairs(step.actors or {}) do actor.spawn(spec) end
end

-- Register the frontend before session activation.
local startup_request_id = replacement_request_id
local git_startup, cli_startup_failure
if prepare_project_skills then
  git_startup = require("frontend.instruction_startup").install {
    peer = tool_settings.git_worktree, prepare = prepare_project_skills,
    resolve = gate_spec.resolve_instruction_scope,
    timeout_ms = startup.frontend == "tui" and runtime_settings.cli_ready_timeout_ms or nil,
    failed = function(message)
      if cli_startup_failure then return cli_startup_failure(message) end
      io.stderr:write("nefor: " .. message:gsub("%c", " ") .. "\n")
      io.stderr:flush()
      nefor.engine.shutdown { code = 1, reason = message, grace_ms = runtime_settings.shutdown_grace_ms }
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
  local frontend_ok, start_cli = pcall(require("config.fixture").run, "cli-frontend", require("libs.cli").start)
  if not frontend_ok then
    return stop_startup { code = "example_fixture_failed", message = tostring(start_cli) }
  end
  startup_request_id, cli_err, cli_startup_failure = start_cli {
    resume_id = resume_id, initial_session_id = startup.session_id, producer_id = sessions.producer_id(),
    is_ready = agentic_loop.is_ready,
    fail_request = agentic_loop.fail_request,
    interrupt_request = agentic_loop.interrupt_request,
    prompt = startup.prompt, format = startup.format, readiness = readiness,
  }
  if cli_err then return stop_startup(cli_err) end
end

-- Register all replay consumers and frontend observers before session activation:
-- resume may synchronously emit its first chunk during init.
local boot_prompt = startup.frontend == "tui" and startup.prompt or nil
if startup.frontend == "tui" and startup.session_id ~= nil then
  local envelope = require("core.envelope")
  startup_request_id = startup_request_id or ("startup-resume-" .. envelope.uuid_lite())
  local replay = require("libs.sessions.replay")
  if direct_tui and boot_prompt ~= nil then
    local expected = { session_id = startup.session_id, producer_id = sessions.producer_id(),
      request_id = startup_request_id, resume_id = resume_id }
    require("frontend.resume_prompt").install(expected, sessions.ready, function()
      agentic_loop.submit(boot_prompt, { submission_id = "request-" .. envelope.uuid_lite() })
      boot_prompt = nil
    end)
  end
  -- Pre-activation failures have no session_start to correlate in the TUI.
  if not private_channel then
    nefor.bus.on_event(session_protocol.transition_failed.kind, function(entry)
      local env = require("core.json_decode").owned(entry.payload)
      local body = env.body
      if not replay.original_broadcast_step(entry) or env.type ~= "event"
          or not replay.acquisition_failure(env.from, body)
          or not replay.failed_acquisition({ session_id = startup.session_id, producer_id = sessions.producer_id(),
            request_id = startup_request_id, resume_id = resume_id }, body)
          or sessions.current_id() ~= nil then return end
      envelope.emit_as("startup", "nefor-tui", chat_protocol.popup {
        level = "error", title = "Startup resume failed", message = body.message,
      })
    end)
  end
end
if resume_id then
  agentic_loop.expect_startup_resume {
    session_id = startup.session_id, producer_id = sessions.producer_id(),
    resume_id = resume_id, request_id = startup_request_id,
  }
end
local prepare_import
if private_channel then
  prepare_import = require("frontend.example_agent").install {
    channel = private_channel, sessions = sessions,
    provider_peers = provider_peers, tool_gate = tool_settings.gate, inspector = inspector_transport,
    validate_import = conversation_manager.validate_import,
    when_terminal_projection_ready = lead_workflow.when_terminal_projection_ready,
    replacement = replacement_request_id ~= nil,
    startup_mode = startup.mode or "safe",
    expected_opening = { session_id = startup.session_id, producer_id = sessions.producer_id(),
      resume_id = resume_id, request_id = startup_request_id },
    shutdown = nefor.engine.shutdown,
  }
end

local function activate_startup(active_session)
  if private_channel and not active_session and not startup.session_id and not replacement_request_id then
    local message = "Could not open a new session"
    if not git_startup then return stop_startup({ code = "private_session_open_failed", message = message }, 1) end
    io.stderr:write("nefor: " .. message .. "\n")
    return nefor.engine.shutdown { code = 1, reason = message, grace_ms = runtime_settings.shutdown_grace_ms }
  end
  if active_session and resume_id and boot_prompt ~= nil and not direct_tui then
    local envelope = require("core.envelope")
    agentic_loop.submit(boot_prompt, { submission_id = "request-" .. envelope.uuid_lite() })
  end
  if import_before_declarations then declare_types() end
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
      nefor.engine.shutdown { code = 1, reason = "example fixture failed", grace_ms = runtime_settings.shutdown_grace_ms }
    end
  end
end

local function open_session()
  if private_channel then
    return sessions.init_import(startup.session_id, startup_request_id, resume_id,
      conversation_manager.validate_import, prepare_import)
  end
  return sessions.init(startup.session_id, startup_request_id, resume_id)
end

-- An import opening validates the whole journal before activation itself;
-- only a plain cold CLI resume needs the checked open.
local function open_and_activate()
  if startup.frontend == "cli" and startup.session_id and not import_before_declarations then
    sessions.init_checked(startup.session_id, startup_request_id, resume_id, activate_startup)
  else
    activate_startup(open_session())
  end
end

-- A repository fixture can observe the opening from its first row.
local opening_ok, opening_err = pcall(require("config.fixture").run, "session-opening", {
  session_id = startup.session_id, producer_id = sessions.producer_id(),
  request_id = startup_request_id, resume_id = resume_id,
  sessions_root = sessions_root, current_session_id = sessions.current_id,
})
if not opening_ok then
  return stop_startup { code = "example_fixture_failed", message = tostring(opening_err) }
end
if not git_startup then
  open_and_activate()
elseif import_before_declarations then
  -- A private replay must seed before the broker starts peers. Publish the
  -- opening only after the live Git query, not as part of the boot handshake.
  local release, discard
  local id = sessions.init_import(startup.session_id, startup_request_id, resume_id,
    conversation_manager.validate_import, prepare_import, function(activate, abort)
      release, discard = activate, abort
    end)
  git_startup.then_activate(function()
    if release then release() end
    activate_startup(id)
  end, discard)
else
  git_startup.then_activate(open_and_activate)
end
