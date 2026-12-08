-- libs/lead-workflow/init.lua — lead-workflow actor (mechanism).
--
-- The composition supplies the actor's settings and collaborators through new.
--
-- ## Tools the lead invokes
--
-- Advertised to tool-gate as a virtual source `lead-workflow`. The
-- gate forwards `tool-gate.tool.invoke` → `lead-workflow.tool.invoke`;
-- this actor handles the forwarded envelopes and emits `tool.result`
-- back. The gate's id-rewriting machinery handles the round-trip.
--
--   * `mag` — write, compile, and apply MAG workflow graphs.
--
--   * `mag-status` — report active/recent graph run state.
--
--   * `mag-terminate` — cancel an active graph run by run_id.
--
-- ## Termination on session exit
--
-- Subscribes to `sessions.session_end`. If any lead-owned kernel runs are
-- active, emits one `mag.kill_run { run_id }` per run and archives each as
-- canceled.

local graph_protocol = require("nefor.graph_protocol")
local tool_protocol = require("nefor.tool_protocol")
local session_protocol = require("nefor.session_protocol")
local engine_protocol = require("nefor.engine_protocol")
local ncp_protocol = require("nefor.ncp_protocol")
local chat_protocol = require("nefor.chat_protocol")
local utf8_prefix = require("nefor.utf8_prefix")
local json_decode = require("core.json_decode")
local json = nefor.json

local mag            = require("libs.mag-workspace")
local run_projection = require("nefor.mag_run_projection")
local RunRegistry    = require("libs.lead-workflow.run-registry")
local TerminalHistory = require("libs.lead-workflow.terminal-history")
local creator_ceiling = require("libs.mag-workspace.creator-ceiling")
local chat_emitter   = require("libs.chat-emitter")
local envelope       = require("core.envelope")
local replay = require("libs.sessions.replay")
local result_text    = require("nefor.mag_result_text")
local tool_display   = require("nefor.tool_display")
local tool           = require("libs.tool")
local approval       = require("nefor.tool_approval")
local shell          = require("nefor.shell")
local model_snapshot = require("nefor.model_snapshot")

local function display_field(label, source, path, kind, extra)
  local value = { label = label, select = { source = source, path = path }, kind = kind }
  for key, item in pairs(extra or {}) do value[key] = item end
  return value
end

local function run_label_field(required)
  return {
    label = "run",
    select = {
      source = "result",
      path = "invocation_label",
      fallback = { source = "args", path = "run_id" },
    },
    kind = "scalar",
    omit = required and nil or "missing",
  }
end

local function display_contract(label, primary, fields, result_kind, result_summary, result_fields, lifecycle)
  return {
    compact = { label = label, primary = primary },
    expanded = { label = label, fields = tool_display.fields(fields) },
    result = { kind = result_kind, text = result_summary, fields = tool_display.fields(result_fields) },
    lifecycle = lifecycle,
  }
end

local function invalid(message)
  return nil, { code = "invalid_lead_workflow_config", message = "lead-workflow: " .. message }
end

local function new(opts, test_hooks)
  if type(opts) ~= "table" then return invalid("options must be a table") end
  local current_session_id = opts.current_session_id
  if type(current_session_id) ~= "function" then
    return invalid("current_session_id must be a function")
  end
  local tool_gate = opts.tool_gate
  local ordered_gate_loss = opts.ordered_gate_loss
  local async_assessment = opts.async_assessment
  if type(tool_gate) ~= "string" or tool_gate == "" then
    return invalid("tool_gate must be a non-empty string")
  end
  local gate_hello = tool_gate .. ".hello"
  local al = opts.agentic_loop
  if type(al) ~= "table" then return invalid("agentic_loop must be an actor instance") end
  local loop = {}
  for _, key in ipairs({ "capability_lost", "acquire_request_obligation", "settle_request_obligation",
      "record_request_outcome", "relay_run_completion", "fail_request", "interrupt_request", "lead_scoped_id",
      "current_request_ids", "mag_authority_lost" }) do
    if type(al[key]) ~= "function" then return invalid("agentic_loop must provide " .. key) end
    loop[key] = al[key]
  end
  al = loop

  local current_invocation
  local publication_failure = {}
  local function emit_as(from, target, body)
    if not current_invocation then return envelope.emit_as(from, target, body) end
    local ok, err, phase = envelope.checked_emit_as(from, target, body)
    if not ok then
      if phase ~= "encoding" and not (nefor.engine.error_kind and nefor.engine.error_kind(err)) then
        error(err, 0)
      end
      error({ tag = publication_failure, cause = err }, 0)
    end
    return true
  end
  local function emit(target, body) return emit_as("engine", target, body) end

  local monotonic_now_ms = function()
    if type(nefor.now_ms) == "function" then return nefor.now_ms() end
    return nil
  end

  local run_registry = RunRegistry.new({
    tombstone_limit = 256,
    mint_id = function()
      return "mag-run-" .. envelope.uuid_lite()
    end,
    now = function()
      if nefor.engine and type(nefor.engine.now) == "function" then
        return nefor.engine.now()
      end
      return os.date("!%Y-%m-%dT%H:%M:%SZ")
    end,
  })

  local dependency_module_roots = {}
  local workspace_store
  local project_build = nil
  local agent_system = nil
  local compose_context = nil
  local resolve_model_snapshot = nil
  -- What a capability call means under an approval policy, as its tool says:
  -- `decide_capability(tool_name, policy, args) -> result, reason`, or nothing
  -- when no tool by that name says. mag-apply decides a workflow's capability
  -- nodes (commands, worktrees) from it, so a node and the tool with the same
  -- capability are judged by one definition.
  local decide_capability = nil

  local SYNC_COMPLETION_GRACE_MS = 3000
  local TERMINATION_CONFIRM_TIMEOUT_MS = 30000
  local grace_scheduler
  local termination_scheduler

  local function default_grace_scheduler(delay_ms, callback)
    local canceled = false
    local cancel = nefor.process.after(math.max(delay_ms, 1), function()
      if not canceled then callback() end
    end)
    return function()
      canceled = true
      cancel()
    end
  end

  local function copy_roots(roots)
    local copy = {}
    for i = 1, #roots do copy[i] = roots[i] end
    return copy
  end

  local function module_roots_for(ws)
    local roots = copy_roots(dependency_module_roots)
    roots[#roots + 1] = ws
    return roots
  end

  local state = {
    -- The in-flight graph's run_id; nil when no graph is running.
    ---@type string|nil
    active_run_id = nil,

    -- Compatibility aliases onto the focused registry. The registry owns
    -- active/terminal state, retention, waiter correlations, and provenance.
    active_runs = run_registry.active_runs,
    completed_runs = run_registry.completed_runs,

    -- One anti-polling timestamp per mag-status target. The all-runs snapshot
    -- has its own key, independent of every explicit run id.
    graph_status_cooldowns = {},

    -- Factory names from the kernel registry, snapshotted from `mag.hello` (at
    -- plugin startup) and refreshed by every `mag.loaded` reply. The single
    -- source of truth for valid factory types (see validate_factories).
    kernel_factories = {},

    -- What each kernel factory's nodes mean for approval, by factory identity,
    -- from the same `mag.hello` / `mag.loaded` bodies. mag-apply assesses a
    -- workflow's nodes from it; a factory missing here cannot be assessed.
    factory_approvals = {},

    -- Preview and assessment requests awaiting their correlated compiler reply.
    pending_mag_load = {},


    -- Invocations awaiting the short terminal-result grace deadline, keyed by
    -- exact run_id. Timeout emits the unchanged async acknowledgment;
    -- terminal settlement claims the same slot for sync delivery.
    completion_grace_waiters = {},
    deferred_receipts = {},

    -- Exact-run synchronous terminate calls, keyed by run_id. Each entry owns
    -- its firing and defensive timeout until canonical terminal settlement.
    termination_waiters = {},

    -- Kernel runs are concurrent: every kernel lifecycle event
    -- (`mag.actor_spawned` / `mag.actor_ready` / `mag.actor_killed` /
    -- `mag.run_complete`) carries its run_id, and the tracker keys straight
    -- into state.active_runs by it — overlapping runs track independently,
    -- no "the in-flight run" singleton.
    mag_authority_lost = false,

    -- Gate-held assessments outlive pending compile entries, so each one
    -- carries the generation it was prepared under; every loss bumps it.
    mag_authority_generation = 0,
  }

  local SOURCE_NAME = "lead-workflow"
  local invoke_kind = tool_protocol.addressed(SOURCE_NAME, tool_protocol.invoke).kind
  local prepare_kind = tool_protocol.addressed(SOURCE_NAME, tool_protocol.prepare).kind
  local cancel_kind = tool_protocol.addressed(SOURCE_NAME, tool_protocol.cancel).kind
  local tool_delivery_invocations = {
    [tool_gate] = tool_protocol.addressed(tool_gate, tool_protocol.invoke).kind,
    [SOURCE_NAME] = invoke_kind,
  }

  local register_active_run
  local submit_loaded_run
  local invalidate_pending_mag_loads
  local graph_status
  local await_run
  local terminate_graph
  local begin_completion_grace
  local cancel_completion_grace
  local take_termination_waiters
  local expire_termination_waiter

  -- The tool source is built once the handlers below exist; every result,
  -- immediate or deferred, settles through it by invocation id.
  local tool_source

  local function emit_tool_result(body)
    if body.kind == tool_protocol.result.kind and current_invocation and current_invocation.id == body.id then
      if current_invocation.settled then return end
      current_invocation.settled = true
    end
    local admitted = envelope.checked_emit_as(SOURCE_NAME, nil, body)
    if admitted then return end
    local fallback = envelope.checked_emit_as(SOURCE_NAME, nil, tool_protocol.result { id = body.id,
      error = "lead-workflow: response could not be published; prior effects are unknown",
      error_code = "output_rejected" })
    if not fallback then
      al.capability_lost(SOURCE_NAME,
        "Lead-workflow response authority unavailable; accepted effects are unknown")
    end
  end

  local function emit_tool_result_ok(firing_id, output, completion_delivery)
    tool_source.result(firing_id, { output = output, completion_delivery = completion_delivery })
  end

  local function emit_await_outcome(firing_id, outcome, completion_delivery)
    local fields = { completion_delivery = completion_delivery }
    if type(outcome) == "table" and outcome.output ~= nil then
      fields.output = outcome.output
    else
      fields.error = type(outcome) == "table" and outcome.error or "mag-await failed"
      if type(outcome) == "table" then
        fields.error_code = outcome.error_code
        fields.run_id = outcome.run_id
        fields.status = outcome.status
        fields.run_name = outcome.run_name
        fields.invocation_label = outcome.invocation_label
        fields.terminal = outcome.terminal
      end
    end
    tool_source.result(firing_id, fields)
  end

  local function emit_tool_result_err(firing_id, err)
    tool_source.result(firing_id, { error = tostring(err) })
  end

  local TERMINATION_CONFIRMATION_STATUSES = {
    terminated = true,
    killed = true,
    cancelled = true,
  }

  local function emit_termination_outcome(firing_id, run, terminal)
    local status = type(terminal) == "table" and terminal.status or nil
    if TERMINATION_CONFIRMATION_STATUSES[status] then
      emit_tool_result_ok(firing_id, {
        canceled = true,
        run_id = run.run_id,
        invocation_label = run.invocation_label,
        status = status,
        workflow_tree = run.terminal_workflow_tree,
        notice = "canonical termination confirmed",
      })
      return
    end
    emit_tool_result_err(firing_id,
      "mag-terminate: incompatible canonical terminal status for " .. run.run_id ..
      ": " .. tostring(status or "unknown"))
  end

  -- The kernel's factory registry is the source of truth for actors. Library
  -- validation already checks the complete contracts;
  -- this control-plane pass keeps its pre-execute error localized.
  --
  -- When no snapshot exists yet (mag plugin not up, or an older plugin that does
  -- not advertise factories), validation is skipped and the kernel's own
  -- spawn-time "unknown factory" failure is the backstop — a graceful degrade,
  -- never a false rejection.
  local function sorted_keys(set)
    local keys = {}
    for k in pairs(set) do keys[#keys + 1] = k end
    table.sort(keys)
    return keys
  end

  local function validate_factories(inventory, firing_id)
    local set = state.kernel_factories
    if type(set) ~= "table" or next(set) == nil then return true end
    for _, entry in ipairs(inventory or {}) do
      local actor = entry.actor
      if set[actor.factory] ~= true then
        emit_tool_result_err(firing_id,
          "mag apply: actor '" .. tostring(entry.address) .. "' uses unknown factory '" ..
          tostring(actor.factory) .. "'. Known factories: " ..
          table.concat(sorted_keys(set), ", ") .. ".")
        return false
      end
    end
    return true
  end

  local function result_boundary(modification)
    local boundary = type(modification.result) == "table" and modification.result.from or nil
    if type(boundary) ~= "table" or type(boundary.leaves) ~= "table"
        or type(boundary.through) ~= "table" or #boundary.leaves + #boundary.through == 0 then
      return nil, "artifact has no structural result boundary"
    end
    return "result", nil
  end

  -- The top-level key of a caller's workspace path, from its invocation. This
  -- is the one place that decides it; today it is the caller's run.
  local function workspace_key(invocation)
    return invocation.run_id
  end

  -- A calling node's workspace belongs to the logical node that directly
  -- contains the calling actor's row in the run tree. The rule knows nothing
  -- about what kind of node that is; the path is the sidebar projection's.
  local function node_workspace(session_id, run, invocation)
    local path = run_projection.enclosing_path(run, invocation.actor_id)
    if not path or #path == 0 then
      return nil, "actor " .. tostring(invocation.actor_id) .. " has no workflow node in run "
        .. tostring(run.run_id)
    end
    return workspace_store.node_workspace(session_id, workspace_key(invocation), path)
  end

  local function compose_agent_system(base, positional_overlay, context_opts)
    local authored = base
    if type(positional_overlay) == "string" and positional_overlay:match("%S") then
      authored = base .. "\n\n---\n\n" .. positional_overlay
    end
    if compose_context == nil then return authored end
    return compose_context(authored, context_opts)
  end

  -- Only an agent given one of this module's MAG tools is taught MAG.
  local function has_mag_tools(params)
    for _, name in ipairs(type(params.tools) == "table" and params.tools or {}) do
      if tool_source.get(name) then return true end
    end
    return false
  end

  local terminal_history = TerminalHistory.new(run_registry.terminal_limit, function(artifact)
    local decoded = mag.decode_artifact(artifact)
    if not decoded or decoded.kind ~= "program" then return end
    return result_boundary(decoded.modification)
  end)

  local function is_llm_actor(actor)
    return actor.factory == "nefor.factory.llm"
        or actor.factory == "nefor.factory.structured-output"
        or actor.factory == "nefor.factory.model-turn"
        or actor.factory == "nefor.factory.model-prompt"
        or actor.factory == "nefor.factory.structured-turn"
        or actor.factory == "nefor.factory.structured-prompt"
  end

  -- Initial actors as run nodes, keyed by actor id. Operation templates have no
  -- actor id until they materialize and appear through actor lifecycle events.
  local function initial_nodes(inventory)
    local nodes_order, nodes = {}, {}
    for _, entry in ipairs(inventory or {}) do
      local actor = entry.actor
      local id = entry.kind == "initial" and tostring(actor.id or "") or ""
      if id ~= "" then
        nodes_order[#nodes_order + 1] = id
        nodes[id] = {
          id = id,
          role = actor.factory,
          reasoner = actor.factory,
          spec = actor,
          status = "pending",
        }
      end
    end
    return nodes_order, nodes
  end

  -- Each model actor's prompt names its node's workspace. An initial actor's node
  -- path is known now. A template actor's path exists only once it materializes,
  -- and one overlay serves every instance, so it is told where its folder will be.
  local function compose_agent_params(inventory, session_id, run_id, logical_nodes)
    local overlay = {}
    if agent_system == nil then return overlay end
    local nodes_order, nodes = initial_nodes(inventory)
    local run = { run_id = run_id, logical_nodes = logical_nodes or {},
      nodes_order = nodes_order, nodes = nodes }
    -- The provenance fields this run's kernel will stamp on that actor's calls.
    local function invocation_of(actor_id)
      return { session_id = session_id, run_id = run_id, actor_id = actor_id }
    end
    for _, entry in ipairs(inventory or {}) do
      local actor = entry.actor
      local params = type(actor.params) == "table" and actor.params or {}
      if is_llm_actor(actor) then
        local context_opts
        if not has_mag_tools(params) then
          context_opts = { mag_context = false }
        elseif entry.kind == "initial" then
          context_opts = { workspace = node_workspace(session_id, run, invocation_of(actor.id)) }
        else
          context_opts = { workspace_parent = workspace_store.run_dir(session_id, workspace_key(invocation_of(nil))) }
        end
        overlay[entry.address] = {
          system = compose_agent_system(agent_system, params.system, context_opts),
        }
      end
    end
    return overlay
  end

  -- ## Workflow approval
  --
  -- A workflow is approved as a unit, when an agent applies it. mag-apply's
  -- decision function folds over every node the kernel would spawn for the
  -- compiled workflow and asks what each means under the applying agent's
  -- approval policy. Once the gate lets the call run, the workflow's own nodes
  -- are not asked about again when they fire.

  local MAX_DETAIL = 200

  local function clip(text)
    local prefix, clipped = utf8_prefix.take(tostring(text), MAX_DETAIL)
    return clipped and (prefix .. "…") or prefix
  end

  local function node_name(node)
    local actor = node.actor
    if node.kind == "template" then
      return tostring(actor.slot or actor.id) .. " (template of " .. tostring(node.operation.id) .. ")"
    end
    return tostring(actor.id)
  end

  -- What an error shows of a node's param: a string as it is, an argument
  -- vector as the command it stands for.
  local function shown(value)
    if type(value) == "table" then
      return "`" .. clip(shell.quote_argv(value) or "(malformed argument vector)") .. "`"
    end
    return "`" .. clip(value) .. "`"
  end

  -- One node under `policy`: result, why, what kind of node, its detail, and
  -- its name. What a kind of node means is not decided here: each kernel
  -- factory declares it (`state.factory_approvals`, from the MAG runtime), and
  -- a capability node means what the tool of that capability says. Anything
  -- that is not defined raises; nothing is assumed safe, unsure or denied.
  local function assess_node(policy, node, approvals)
    local actor = node.actor
    local params = type(actor.params) == "table" and actor.params or {}
    local declared = approvals[actor.factory]
    local noun, judge = declared.noun, declared.judge
    if judge.kind == "noop" then return approval.safe, nil, noun end
    if judge.kind == "capability" then
      local detail = shown(params[judge.shown])
      -- A param bound at run time means what the factory says it means.
      local bound_result, bound_reason
      for _, binding in ipairs(type(actor.parameter_bindings) == "table" and actor.parameter_bindings or {}) do
        local param = type(binding) == "table" and type(binding.path) == "table" and binding.path[1] or nil
        local meaning = judge.runtime_bound[param]
        if meaning == nil then
          error("its factory does not say what binding `" .. tostring(param) .. "` at run time means", 0)
        end
        if meaning ~= "ignored" and (bound_result == nil
            or approval.combine(bound_result, meaning[1]) ~= bound_result) then
          bound_result, bound_reason = meaning[1], meaning[2]
        end
      end
      if bound_result ~= nil then return bound_result, bound_reason, noun, detail end
      local args = {}
      for _, name in ipairs(judge.arguments) do args[name] = params[name] end
      local result, reason = decide_capability(judge.tool, policy, args)
      return result, reason, noun, detail
    end

    error("its factory declares the unknown approval kind `" .. tostring(judge.kind) .. "`", 0)
  end

  -- Fold a decoded workflow into one result for `policy`: denied dominates,
  -- then unsure, then safe. Every node that is not safe is listed in the
  -- reason, not only the first. A node that cannot be assessed is an error,
  -- not a result: then the function returns nil and a message listing every
  -- such node.
  local function assess_workflow(policy, decoded, approvals)
    local ceiling = creator_ceiling.check(policy, decoded, approvals)
    if not ceiling.allowed then return nil, creator_ceiling.describe(ceiling) end
    local state_ = mag.fold_nodes(decoded, { result = approval.safe, offenders = {}, failures = {} },
      function(sofar, node)
        local ok, result, why, kind, detail, name = pcall(assess_node, policy, node, approvals)
        if not ok then
          sofar.failures[#sofar.failures + 1] = "- node `" .. node_name(node) .. "`: " .. tostring(result)
          return sofar
        end
        local problem = approval.check_decision(result, why)
        if problem then
          sofar.failures[#sofar.failures + 1] = "- node `" .. node_name(node)
            .. "`: its decision is invalid: " .. problem
          return sofar
        end
        sofar.result = approval.combine(sofar.result, result)
        if result ~= approval.safe then
          sofar.offenders[#sofar.offenders + 1] = "- node `" .. (name or node_name(node)) .. "` ("
            .. tostring(kind) .. ")" .. (detail and (" " .. detail) or "") .. ": " .. why
        end
        return sofar
      end)
    if #state_.failures > 0 then
      return nil, "the workflow could not be assessed:\n" .. table.concat(state_.failures, "\n")
    end
    if state_.result == approval.safe then return approval.safe end
    local count = #state_.offenders
    return state_.result, "the workflow declares " .. count .. (count == 1 and " node" or " nodes")
      .. " not shown to be allowed under the " .. policy .. " approval policy:\n"
      .. table.concat(state_.offenders, "\n")
  end

  -- Track a submitted run for mag-status. Definition inventory is used for
  -- validation and overlays, but only concrete initial actors become runtime
  -- nodes here; operation templates appear only after materialization emits an
  -- actor lifecycle event. Node summaries carry the factory under `reasoner`,
  -- matching what the chat surface renders (chat/run_panel.lua).
  register_active_run = function(run_id, inventory, terminal, firing_id, run_name, session_id,
      dispatcher_id, owner_resume, request_ids)
    local nodes_order, nodes = initial_nodes(inventory)
    local run = run_registry:register({
      run_id = run_id,
      run_name = run_name,
      session_id = session_id,
      terminal = terminal,
      dispatch_firing_id = firing_id,
      dispatcher_id = dispatcher_id,
      owner_resume = owner_resume,
      request_ids = request_ids,
      nodes_order = nodes_order,
      nodes = nodes,
    })
    state.active_run_id = run_id
    if type(al.acquire_request_obligation) == "function" then
      al.acquire_request_obligation(run.request_ids, "run:" .. run_id, session_id)
    end
    return run
  end

  local function ordered_node_summaries(run)
    local out = {}
    for _, id in ipairs(run.nodes_order or {}) do
      local node = run.nodes and run.nodes[id]
      if node then
        out[#out + 1] = {
          id = node.id,
          role = node.role,
          reasoner = node.reasoner,
          status = node.status,
          started_at = node.started_at,
          completed_at = node.completed_at,
          last_tool = node.last_tool,
          last_tool_args = node.last_tool_args,
          chat_id = node.chat_id,
          output_path = node.output_path,
          output_relpath = node.output_relpath,
          error = node.error,
        }
      end
    end
    return out
  end

  local function summarize_run(run)
    if type(run) ~= "table" then return nil end
    return {
      run_id = run.run_id,
      invocation_label = run.invocation_label,
      run_name = run.run_name,
      status = run.status,
      dispatched_at = run.dispatched_at,
      updated_at = run.updated_at,
      terminal = run.terminal,
      nodes = ordered_node_summaries(run),
      result = run.result,
      error = run.error,
      cancel_reason = run.cancel_reason,
    }
  end

  local function refresh_active_run_id()
    local latest_id, latest_at
    for run_id, run in pairs(state.active_runs) do
      local at = tostring(run.dispatched_at or "")
      if latest_at == nil or at > latest_at or (at == latest_at and run_id > latest_id) then
        latest_id, latest_at = run_id, at
      end
    end
    state.active_run_id = latest_id
  end

  -- The tracked run a kernel lifecycle event belongs to. Every kernel event
  -- carries its run_id (runs are concurrent — overlapping runs must track
  -- independently); an event for a run we don't track (already closed, or not
  -- ours) resolves to nil and is ignored.
  local function mag_event_run(body)
    local run_id = body.run_id
    return type(run_id) == "string" and state.active_runs[run_id] or nil
  end

  -- `mag.run_started`: mark the run running.
  local function mark_mag_run_started(body)
    local run = mag_event_run(body)
    if not run then return end
    run_registry:mark_running(run.run_id)
  end

  -- Track one kernel actor lifecycle transition against its run's node table —
  -- the same per-firing truth the chat surface tracks: spawned → pending,
  -- ready/busy → running, idle → done, killed → killed. A later firing moves a
  -- idle actor back to running. The event's run_id names the run. A
  -- mid-run spawn (`mag.apply`) appends a node the dispatch-time modification
  -- didn't carry.
  local function mark_mag_actor(body, status)
    local run = mag_event_run(body)
    local actor_id, factory = body.id, body.factory
    if not run or type(actor_id) ~= "string" or actor_id == "" then return end
    local ts = monotonic_now_ms() or 0
    run.updated_at = ts
    local node = run.nodes[actor_id]
    if not node then
      node = {
        id = actor_id,
        role = factory,
        reasoner = factory,
        spec = body.spec or {},
        status = "pending",
      }
      run.nodes[actor_id] = node
      run.nodes_order[#run.nodes_order + 1] = actor_id
    end
    if type(factory) == "string" then
      node.reasoner = factory
      node.role = node.role or factory
    end
    if status == "ready" then
      node.status = "pending"
    elseif status == "running" or status == "working" then
      node.status = "running"
      node.started_at = node.started_at or ts
      node.activation_started_at_ms = node.activation_started_at_ms or ts
    elseif status == "idle" then
      node.status = "done"
      node.settled_at_ms = ts
      node.activation_started_at_ms = nil
    elseif status == "killed" then
      node.status = "killed"
      node.completed_at = node.completed_at or ts
    elseif status == "done" then
      -- A completed run's teardown sweep (mag.actor_killed reason
      -- "run_complete"): the node finished, it wasn't terminated. Terminal
      -- states (killed from a mid-run kill) keep their truth.
      if node.status == "pending" or node.status == "running"
          or node.status == "working" or node.status == "idle" then
        node.status = "done"
        node.completed_at = node.completed_at or ts
        node.settled_at_ms = ts
        node.activation_started_at_ms = nil
      end
    end
    -- Ready means resident, not active. The lead's compact status vocabulary
    -- uses pending/running/done while busy/idle boundaries contribute the same
    -- active-time intervals as the sidebar's idle/working states.
    run.group_activity = run_projection.advance_group_activity(run, run.nodes, ts)
  end

  -- `mag.run_complete` (the sink's terminal signal, ahead of the terminal
  -- mag.run_result): the kernel emits no per-actor "done", so every actor still
  -- pending/running flips to done here; killed actors keep their terminal
  -- state. Mirrors the chat surface's run panel (examples/nefor-agent/chat/run_panel.lua).
  local function mark_mag_run_complete(body)
    local run = mag_event_run(body)
    if not run then return end
    local ts = monotonic_now_ms() or 0
    run.updated_at = ts
    for _, id in ipairs(run.nodes_order or {}) do
      local node = run.nodes[id]
      if node and (node.status == "pending" or node.status == "running"
          or node.status == "working" or node.status == "idle") then
        node.status = "done"
        node.completed_at = node.completed_at or ts
        node.settled_at_ms = node.settled_at_ms or ts
        node.activation_started_at_ms = nil
      end
    end
    run.group_activity = run_projection.advance_group_activity(run, run.nodes, ts)
  end

  -- Snapshot the kernel registry's factory names from a mag.hello / mag.loaded
  -- body. This is the source of truth for factory validation
  -- (validate_factories).
  local function capture_kernel_factories(body)
    if type(body.factory_contracts) ~= "table" then return end
    local set = {}
    for _, contract in ipairs(body.factory_contracts) do
      local identity = type(contract) == "table" and contract.identity or nil
      if type(identity) == "string" then set[identity] = true end
    end
    state.kernel_factories = set
    -- What each factory's nodes mean for approval, as the factories declare.
    if type(body.factory_approvals) == "table" then
      state.factory_approvals = body.factory_approvals
    end
  end

  -- The lead reads paths; the model needs content. Read the sink's output file so
  -- the run-completion turn carries the actual result, not just a path. Best
  -- effort — an unreadable path yields an empty relayed result while the visible
  -- graph-result block still retains the artifact location.
  local function read_output_file(path)
    if type(path) ~= "string" or path == "" then return nil end
    local fh, err = io.open(path, "r")
    if not fh then return nil, err end
    local content, read_err = fh:read("*a")
    fh:close()
    return content, read_err
  end

  -- The relay text for a run result's inline `result` (the sink's final answer
  -- riding mag.run_result): its text when it carries one, the encoded payload
  -- otherwise. nil when there is no usable result — the caller falls back to
  -- reading the persisted output file.
  local function mag_result_text(result)
    if type(result) ~= "table" then return nil end
    local semantic = result.semantic_type
    if type(semantic) == "table"
        and semantic.name == "nefor.contracts.TextAnswer"
        and type(result.value) == "string" then
      return result.value
    end
    if type(result.text) == "string" and #result.text > 0 then
      return result.text
    end
    local ok, encoded = pcall(json.encode, result)
    if ok and type(encoded) == "string" then return encoded end
    return nil
  end

  -- Relay a kernel run's completion to the model as a fresh orchestrator turn
  -- (agentic-loop's deferred-queue + flush → new user-role turn).
  -- `format_deferred` frames the sink content. The output path stays on the
  -- visible graph-result block unless reading it failed.
  local function completion_payload(run_id, run_name, ok, content, err)
    if ok then
      local content_available = type(content) == "string" and content:find("%S") ~= nil
      return {
        run_id = run_id,
        run_name = run_name,
        status = "success",
        content_available = content_available,
        output = content_available and content or nil,
        error = err,
      }
    end
    return {
      run_id = run_id,
      run_name = run_name,
      status = "failed",
      error = err,
    }
  end

  local function relay_kernel_completion(run, ok, content, err)
    if type(al.relay_run_completion) ~= "function" then return false end
    local completion = completion_payload(run.run_id, run.run_name, ok, content, err)
    completion.workflow_tree = run.terminal_workflow_tree
    completion.request_ids = run.request_ids
    return al.relay_run_completion(completion)
  end

  local function settle_request_run(run)
    if type(al.settle_request_obligation) == "function" then
      al.settle_request_obligation(run.request_ids, "run:" .. run.run_id)
    end
  end

  local function settle_undeliverable_completion(run, message)
    al.record_request_outcome(run.request_ids, "error", {
      code = "completion_undeliverable",
      message = message,
      run_id = run.run_id,
    })
    settle_request_run(run)
    emit("nefor-tui", chat_protocol.error_appended {
      title = "Detached result undeliverable",
      message = message,
      non_terminal = true,
    })
  end

  local function record_request_run_failure(run, body, err)
    local status = body.status == "killed" and "interrupted" or "error"
    al.record_request_outcome(run.request_ids, status, {
      code = body.status == "killed" and "interrupted" or "mag_run_failed",
      message = tostring(err),
      run_id = run.run_id,
    })
  end

  local function resume_run_owner(run, completion)
    local owner = run.owner_resume
    if type(owner) ~= "table" or type(owner.run_id) ~= "string"
        or type(owner.actor_id) ~= "string" then
      return false
    end
    emit_as(SOURCE_NAME, "mag", graph_protocol.resume_actor {
      run_id = owner.run_id,
      actor_id = owner.actor_id,
      conversation_id = owner.conversation_id,
      message = {
        role = "user",
        content = result_text.format_deferred(completion),
        input_cause = "internal_async_completion",
      },
    })
    return true
  end

  -- Append the transcript run-result block (`chat.graph_result.append`) for a
  -- closed kernel run. Carries status + run id/name + the sink's output
  -- PATH; the output CONTENT is deliberately omitted — it arrives separately as
  -- the relayed fresh turn (relay_kernel_completion), so duplicating it here
  -- would double-render it. `run` is read after the registry's canonical
  -- transition and node finalization, exactly the state the block should show.
  local function emit_mag_result_block(run, status, output_path, err)
    local block = chat_protocol.graph_result_appended {
      run_id   = run.run_id,
      run_name = run.run_name,
      status   = status,
      nodes    = ordered_node_summaries(run),
      invocation_label = run.invocation_label,
      invocation_kind = run.invocation_kind,
    }
    if status == "success" then
      if type(output_path) == "string" and #output_path > 0 then
        block.output = "output_path: " .. output_path
      end
    elseif type(err) == "string" and #err > 0 then
      block.error = err
    end
    if type(run.duration_ms) == "number" then block.duration_ms = run.duration_ms end
    emit("nefor-tui", block)
  end

  -- Close a kernel run on its terminal mag.run_result. Updates run/mag-status
  -- state with the sink's output PATH, appends the visible run-result block,
  -- then relays the completion to the model as a fresh turn (item 2 parity).
  -- The relayed content is the sink's final result carried INLINE on the reply
  -- (`body.result` — the model needs the answer, not a path); the persisted
  -- output file is the fallback when the reply predates the inline result.
  local function handle_mag_run_result(body)
    local run_id = body.run_id or body.in_reply_to
    if type(run_id) ~= "string" then return end
    local run = state.active_runs[run_id]
    if not run then return end
    local terminal_ms = monotonic_now_ms() or 0
    run.active_at_terminal = run_projection.active_groups(run, run.nodes)

    -- A parent terminal settles admitted completions, but cannot stand in for
    -- a typed delivery receipt still in flight.
    for _, child_run in ipairs(run.owner_delivery_from or {}) do
      if not child_run.deferred_call_id or child_run.deferred_accepted then
        settle_request_run(child_run)
      end
    end
    run.owner_delivery_from = {}

    local settled, transitioned = run_registry:settle(run_id, body)
    if not transitioned then return end
    run = settled.run
    if state.active_run_id == run_id then refresh_active_run_id() end

    local ts = terminal_ms
    local failed = body.status == "failed" or body.status == "killed"
    local err = body.error
      or (body.status == "killed" and "run killed" or "mag run failed")
    if failed and #run.request_ids > 0 then record_request_run_failure(run, body, err) end
    local results = {}
    if not failed and type(run.terminal) == "string" and body.output_path ~= nil then
      results[run.terminal] = { output = { output_path = body.output_path } }
    end
    run.result = failed and nil or results
    run.error = failed and err or nil
    if type(results) == "table" then
      for node_id, value in pairs(results) do
        local node = run.nodes and run.nodes[node_id]
        if node then
          node.status = "done"
          node.completed_at = node.completed_at or ts
          if type(value.output) == "table" then
            node.output_path = value.output.output_path
            node.output_relpath = value.output.output_relpath
          end
        end
      end
    end
    for _, id in ipairs(run.nodes_order or {}) do
      local node = run.nodes and run.nodes[id]
      if node and (node.status == "pending" or node.status == "running"
          or node.status == "working" or node.status == "idle") then
        node.status = failed and (body.status == "killed" and "killed" or "error") or "done"
        node.completed_at = node.completed_at or ts
        node.settled_at_ms = node.settled_at_ms or ts
        if failed then node.error = err end
      end
    end
    run.group_activity = run_projection.advance_group_activity(run, run.nodes, ts)
    run.terminal_workflow_tree = run_projection.format_tree(run, ts, true)
    if type(settled.outcome) == "table" and type(settled.outcome.output) == "table" then
      settled.outcome.output.workflow_tree = run.terminal_workflow_tree
    elseif type(settled.outcome) == "table" and type(settled.outcome.error) == "string" then
      settled.outcome.error = settled.outcome.error .. "\nWorkflow:\n" .. run.terminal_workflow_tree
    end

    for _, firing_id in ipairs(settled.waiters) do
      emit_await_outcome(firing_id, settled.outcome)
    end

    local grace_waiter = cancel_completion_grace(run_id)
    if grace_waiter then
      emit_await_outcome(grace_waiter.firing_id, settled.outcome, "sync")
    end

    local termination_waiters = take_termination_waiters(run_id)
    for _, waiter in ipairs(termination_waiters or {}) do
      emit_termination_outcome(waiter.firing_id, run, body)
    end

    if not run_registry:claim_delivery(run_id) then return end
    local root_owned = run.dispatcher_id == nil
    if root_owned and not grace_waiter and not termination_waiters then
      emit_mag_result_block(run, failed and "failed" or "success",
        failed and nil or body.output_path, failed and err or nil)
    end
    -- Operator results remain visible and awaitable, but are not lead input.
    if run.operator_owned then return end
    local suppress = grace_waiter or termination_waiters or #settled.waiters > 0
    if run.deferred_call_id and (suppress or not run.deferred_acknowledged or run.terminate_reason) then
      if run.deferred_acknowledged then
        emit_as(SOURCE_NAME, "mag", graph_protocol.deferred_reply {
          id = run.deferred_call_id, disposition = "discard",
        })
      end
      settle_request_run(run)
      return
    end
    if suppress then
      settle_request_run(run)
      return
    end
    local content, read_error, artifact_content
    if not failed then
      content = mag_result_text(body.result)
      if content == nil then
        content, read_error = read_output_file(body.output_path)
        artifact_content = content
        if read_error then
          read_error = string.format("Could not read result output at %q: %s", body.output_path, read_error)
        end
      end
    end
    if not root_owned then
      local completion = completion_payload(run_id, run.run_name, not failed, content,
        failed and err or read_error)
      local owner = run.owner_resume and state.active_runs[run.owner_resume.run_id] or nil
      if run.deferred_call_id then
        owner = state.active_runs[run.deferred_parent_run_id]
        if owner then
          owner.owner_delivery_from[#owner.owner_delivery_from + 1] = run
          state.deferred_receipts[run.deferred_call_id] = run
          local path
          if completion.content_available and type(body.output_path) == "string" and body.output_path ~= "" then
            -- Render the canonical artifact bytes on this route. An inline
            -- TextAnswer, for example, can omit the persisted typed envelope.
            artifact_content = artifact_content or read_output_file(body.output_path)
            if artifact_content then
              path = body.output_path
              completion.output = artifact_content
            end
          end
          local before, text, after = result_text.deferred_parts(completion)
          emit_as(SOURCE_NAME, "mag", graph_protocol.deferred_reply {
            id = run.deferred_call_id, disposition = "deliver",
            value = {before = before, text = text, after = after,
              output_path = {present = path ~= nil, value = path or ""}},
          })
          return
        end
      end
      if owner then
        -- Install the pending receipt before routing; a kernel rejection must
        -- settle this obligation explicitly rather than leave it on a dead actor.
        owner.owner_delivery_from[#owner.owner_delivery_from + 1] = run
        run.owner_delivery_acked = false
      end
      if not owner or not resume_run_owner(run, completion) then
        nefor.log.warn("lead-workflow: detached result owner is no longer resumable", {
          run_id = run_id,
          owner_run_id = run.owner_resume and run.owner_resume.run_id,
          owner_actor_id = run.owner_resume and run.owner_resume.actor_id,
        })
        settle_undeliverable_completion(run, "detached result owner is no longer resumable")
      end
      return
    end
    if failed then
      -- A TUI termination is already a user decision. Settlement and visibility
      -- still happen, but feeding the kill back as a task would restart the lead.
      if run.terminate_reason ~= "user-tui-termination" then
        relay_kernel_completion(run, false, nil, err)
      else
        if type(al.interrupt_request) == "function" then
          for _, request_id in ipairs(run.request_ids or {}) do al.interrupt_request(request_id) end
        end
      end
      settle_request_run(run)
      return
    end
    relay_kernel_completion(run, true, content, read_error)
    settle_request_run(run)
  end

  local function handle_mag_pre_start_error(body)
    local run_id = body.in_reply_to
    local run = type(run_id) == "string" and state.active_runs[run_id] or nil
    if not run or run.phase ~= "queued" or run.dispatch_firing_id == nil then return false end
    local message = tostring(body.message or "MAG rejected the run before it started")
    local rejected, transitioned = run_registry:reject(run_id, message)
    if not transitioned then return false end
    refresh_active_run_id()
    al.record_request_outcome(run.request_ids, "error", {
      code = "execute_rejected", message = message, run_id = run_id,
    })
    for _, firing_id in ipairs(rejected.waiters) do emit_await_outcome(firing_id, rejected.outcome) end
    local grace = cancel_completion_grace(run_id)
    if grace then emit_await_outcome(grace.firing_id, rejected.outcome, "sync") end
    for _, waiter in ipairs(take_termination_waiters(run_id) or {}) do
      emit_tool_result_err(waiter.firing_id, message)
    end
    if not grace and #rejected.waiters == 0 then
      emit_mag_result_block(run, "failed", nil, message)
      if not run.operator_owned then
        relay_kernel_completion(run, false, nil, "Execute rejected before starting: " .. message)
      end
    end
    settle_request_run(run)
    return true
  end

  -- `chat.interrupt_all` also stops detached workflows. The lead loop can
  -- interrupt only its own turn; this registry tracks the dispatched runs.
  --
  -- TERMINATING interrupt (`terminate = true`): a dispatched run is ephemeral —
  -- its only output is the relayed result, so an interrupt must STOP it, not
  -- gracefully cancel one tool and let the run's agent llm re-fire. A GRACEFUL
  -- interrupt here reproduced the incident: it cancelled the agent's bash, the
  -- agent llm absorbed that as a normal tool failure and answered "Completed",
  -- and the sub-run settled `completed` — relaying success for an interrupted
  -- run. Terminate instead cancels the in-flight work (the bash's process group
  -- dies, a nested sub-run is interrupted down the chain) AND ends the run
  -- FAILED so no actor re-fires. The terminal failed `mag.run_result` relays
  -- into the lead's next turn (handle_mag_run_result → relay_kernel_completion)
  -- carrying "interrupted by user" as a failure — never a silent disappearance
  -- and never a phantom success. Idempotent: a run with nothing in flight
  -- cancels 0 and still ends failed; a run already reaped is a kernel no-op.
  local function interrupt_active_runs()
    local ids = {}
    for run_id, _ in pairs(state.active_runs) do ids[#ids + 1] = run_id end
    table.sort(ids)
    for _, run_id in ipairs(ids) do
      run_registry:mark_terminating(run_id, "interrupt-all")
      emit_as(SOURCE_NAME, "mag", graph_protocol.interrupt_run { run_id = run_id, terminate = true })
    end
    nefor.log.info("lead-workflow: interrupt_all — terminated active dispatched runs", {
      count = #ids,
    })
    return #ids
  end

  -- Completeness for the general cancel route: a `tool.cancel` addressed to a
  -- submitted dispatch firing propagates into its standard active run. This
  -- covers fresh file-based apply and lead-called eval identically.
  local function interrupt_run_by_dispatch_firing(firing_id)
    if type(firing_id) ~= "string" then return false end
    local hit = false
    for run_id, run in pairs(state.active_runs) do
      if run.dispatch_firing_id == firing_id then
        run_registry:mark_terminating(run_id, "dispatch-canceled")
        emit_as(SOURCE_NAME, "mag", graph_protocol.interrupt_run { run_id = run_id, terminate = true })
        hit = true
      end
    end
    return hit
  end

  local function resolve_invocation(metadata, direct_default_principal)
    local has_invocation = type(metadata) == "table" and metadata.invocation ~= nil
    if not has_invocation then
      local session_id = current_session_id()
      if type(session_id) ~= "string" or session_id == "" then
        return nil, "no active session"
      end
      local caller_id = type(metadata) == "table" and metadata.caller_id or nil
      local principal = direct_default_principal or "subagent"
      if principal ~= "operator" and type(caller_id) == "string" and type(al.lead_scoped_id) == "function"
          and al.lead_scoped_id(caller_id) == true then
        principal = "lead"
      end
      local request_ids = {}
      if principal == "lead" and type(al.current_request_ids) == "function" then
        request_ids = al.current_request_ids()
      end
      return {
        session_id = session_id,
        principal = principal,
        direct = true,
        request_ids = request_ids,
      }
    end

    local invocation, validation_error = chat_emitter.validate_invocation(metadata.invocation)
    if not invocation then
      return nil, "invalid invocation provenance: " .. tostring(validation_error)
    end
    if current_session_id() ~= invocation.session_id then
      return nil, "invocation session is no longer active"
    end
    local request_ids = {}
    if invocation.principal == "subagent" then
      local owner_run = run_registry:get(invocation.run_id)
      request_ids = owner_run and owner_run.request_ids or {}
    else
      if type(al.current_request_ids) == "function" then
        request_ids = al.current_request_ids()
      end
    end
    return {
      session_id = invocation.session_id,
      principal = invocation.principal,
      invocation = invocation,
      deferred_reply = metadata.invocation.deferred_reply == true,
      dispatcher_id = invocation.principal == "subagent" and invocation.actor_id or nil,
      conversation_id = invocation.conversation_id,
      owner_run_id = invocation.principal == "subagent" and invocation.run_id or nil,
      request_ids = request_ids,
    }
  end

  local function run_control_context(metadata)
    local provenance, err = resolve_invocation(metadata)
    if not provenance then return nil, err end
    return {
      session_id = provenance.session_id,
      principal = provenance.principal,
      dispatcher_id = provenance.dispatcher_id,
      owning_run_id = provenance.invocation and provenance.invocation.run_id or nil,
    }, nil
  end

  local function authorize_control_target(context, run_id)
    if context.dispatcher_id ~= nil and context.owning_run_id == run_id then
      return nil, RunRegistry.authority_error("run_control_self",
        "an agent cannot control its owning run", run_id)
    end
    return run_registry:authorize(run_id, context.session_id, context.dispatcher_id)
  end

  await_run = function(firing_id, args, metadata)
    local context, provenance_error = run_control_context(metadata)
    if not context then
      emit_await_outcome(firing_id, RunRegistry.typed_error(
        "await_run_session_ended", provenance_error, args and args.run_id))
      return
    end
    local run, err = authorize_control_target(context, args and args.run_id)
    local result
    if not run then
      result = { immediate = err }
    elseif run.phase == "terminal" then
      result = { immediate = run.canonical }
    else
      run.waiters[firing_id] = true
      run_registry.waiter_runs[firing_id] = run.run_id
      result = { waiting = true, run = run }
    end
    if result.immediate then emit_await_outcome(firing_id, result.immediate) end
  end

  local function schedule_timer(scheduler, delay_ms, callback)
    return (scheduler or default_grace_scheduler)(delay_ms, callback)
  end

  take_termination_waiters = function(run_id)
    local waiters = state.termination_waiters[run_id]
    if not waiters then return nil end
    state.termination_waiters[run_id] = nil
    for _, waiter in ipairs(waiters) do
      if type(waiter.cancel_timer) == "function" then waiter.cancel_timer() end
    end
    return waiters
  end

  expire_termination_waiter = function(run_id, firing_id)
    local waiters = state.termination_waiters[run_id]
    if not waiters then return false end
    for index, waiter in ipairs(waiters) do
      if waiter.firing_id == firing_id then
        table.remove(waiters, index)
        if #waiters == 0 then state.termination_waiters[run_id] = nil end
        emit_tool_result_err(firing_id,
          "mag-terminate: timed out awaiting canonical terminal confirmation for " .. run_id)
        return true
      end
    end
    return false
  end

  terminate_graph = function(firing_id, args, metadata)
    local run_id = args.run_id
    if run_id == "" then
      emit_tool_result_err(firing_id, "mag-terminate: run_id must not be empty")
      return
    end

    local context, context_error = run_control_context(metadata)
    if not context then
      emit_tool_result_ok(firing_id, {
        canceled = false, run_id = run_id, status = "run_control_invalid_provenance",
        notice = context_error,
      })
      return
    end
    local run, lookup_err = authorize_control_target(context, run_id)
    if not run or run.phase == "terminal" then
      emit_tool_result_ok(firing_id, {
        canceled = false,
        run_id = run_id,
        invocation_label = run and run.invocation_label or nil,
        status = lookup_err and lookup_err.error_code or "not_active",
        notice = lookup_err and lookup_err.error or "graph run is already terminal",
      })
      return
    end

    local first_request = run.phase ~= "terminating"
    run_registry:mark_terminating(run_id, "mag-terminate")
    if first_request then
      emit_as(SOURCE_NAME, "mag", graph_protocol.kill_run { run_id = run_id })
    end
    local waiter = { firing_id = firing_id }
    local waiters = state.termination_waiters[run_id] or {}
    state.termination_waiters[run_id] = waiters
    waiters[#waiters + 1] = waiter
    waiter.cancel_timer = schedule_timer(termination_scheduler,
      TERMINATION_CONFIRM_TIMEOUT_MS, function()
        expire_termination_waiter(run_id, firing_id)
      end)
  end

  local GRAPH_STATUS_COOLDOWN_SECONDS = 60
  local GRAPH_STATUS_COOLDOWN_LIMIT = 256
  local GRAPH_STATUS_ALL_KEY = "all-runs"
  local graph_status_now = os.time

  local function graph_status_target(run_id)
    if type(run_id) == "string" and run_id ~= "" then
      return "run:" .. run_id, "run_id " .. run_id
    end
    return GRAPH_STATUS_ALL_KEY, "all runs"
  end

  local function prune_graph_status_cooldowns(now)
    local cooldowns = state.graph_status_cooldowns
    local count = 0
    local oldest_key
    local oldest_at
    for key, checked_at in pairs(cooldowns) do
      if (now - checked_at) >= GRAPH_STATUS_COOLDOWN_SECONDS then
        cooldowns[key] = nil
      else
        count = count + 1
        if oldest_at == nil or checked_at < oldest_at
            or (checked_at == oldest_at and key < oldest_key) then
          oldest_key = key
          oldest_at = checked_at
        end
      end
    end
    return count, oldest_key
  end

  graph_status = function(firing_id, args, metadata)
    local context, context_error = run_control_context(metadata)
    if not context then
      emit_tool_result_err(firing_id, "mag-status: " .. tostring(context_error))
      return
    end
    local now = graph_status_now()
    local run_id = args and args.run_id
    local authorized_run
    local lookup_err
    if type(run_id) == "string" and run_id ~= "" then
      authorized_run, lookup_err = authorize_control_target(context, run_id)
      if lookup_err and (lookup_err.error_code == "run_control_unauthorized"
          or lookup_err.error_code == "run_control_self") then
        emit_tool_result_ok(firing_id, {
          active = false,
          run_id = run_id,
          status = lookup_err.error_code,
          notice = lookup_err.error,
          error_code = lookup_err.error_code,
        })
        return
      end
    end
    local target_key, target_label = graph_status_target(run_id)
    local cooldown_count, oldest_key = prune_graph_status_cooldowns(now)
    if state.graph_status_cooldowns[target_key] ~= nil then
      emit_tool_result_err(firing_id,
        "mag-status blocked for " .. target_label .. ": you called it less than " ..
        GRAPH_STATUS_COOLDOWN_SECONDS .. "s ago. " ..
        "Graph results arrive automatically — do not poll. " ..
        "Stop calling mag-status and wait for the result to arrive, or address the user.")
      return
    end
    if cooldown_count >= GRAPH_STATUS_COOLDOWN_LIMIT then
      state.graph_status_cooldowns[oldest_key] = nil
    end
    state.graph_status_cooldowns[target_key] = now

    local restored = {}
    if context.principal == "lead" then
      local live_count = 0
      for _, run in ipairs(state.completed_runs) do
        if run.session_id == context.session_id then live_count = live_count + 1 end
      end
      restored = terminal_history.recent(context.session_id, live_count)
    end

    if type(run_id) == "string" and run_id ~= "" then
      if authorized_run then
        emit_tool_result_ok(firing_id, {
          active = authorized_run.phase ~= "terminal",
          run_id = authorized_run.run_id,
          invocation_label = authorized_run.invocation_label,
          run = summarize_run(authorized_run),
        })
        return
      end
      for _, summary in ipairs(restored) do
        if summary.run_id == run_id then
          emit_tool_result_ok(firing_id, { active = false, run_id = run_id, run = summary })
          return
        end
      end
      emit_tool_result_ok(firing_id, {
        active = false,
        run_id = run_id,
        status = lookup_err and lookup_err.error_code or "unknown",
        notice = lookup_err and lookup_err.error or "graph run not found",
        error_code = lookup_err and lookup_err.error_code or nil,
      })
      return
    end

    local active, recent = {}, {}
    local visible = context.dispatcher_id and run_registry:direct_runs(context.dispatcher_id) or nil
    if visible then
      for _, run in ipairs(visible) do
        local summary = summarize_run(run)
        if run.phase == "terminal" then recent[#recent + 1] = summary
        else active[#active + 1] = summary end
      end
    else
      for _, run in pairs(state.active_runs) do active[#active + 1] = summarize_run(run) end
      for _, run in ipairs(state.completed_runs) do recent[#recent + 1] = summarize_run(run) end
    end
    table.sort(active, function(a, b) return tostring(a.dispatched_at) < tostring(b.dispatched_at) end)
    table.sort(recent, function(a, b) return tostring(a.dispatched_at) < tostring(b.dispatched_at) end)
    for _, summary in ipairs(recent) do restored[#restored + 1] = summary end
    emit_tool_result_ok(firing_id, { active = active, recent = restored })
  end

  local function reconcile_mag_authority_loss(reason)
    state.mag_authority_generation = state.mag_authority_generation + 1
    if state.mag_authority_lost then return 0 end
    state.mag_authority_lost = true
    state.deferred_receipts = {}
    local message = tostring(reason or "MAG execution authority was lost")
    if type(al.mag_authority_lost) == "function" then
      -- Force the request-level unknown outcome before any obligation release can
      -- recheck and publish a previously recorded success.
      al.mag_authority_lost({
        code = "mag_authority_lost",
        message = message,
        authority = "mag",
        outcome = "unknown",
      })
    end

    for _, pending in pairs(state.pending_mag_load) do
      invalidate_pending_mag_loads(pending.firing_id)
      emit_tool_result_err(pending.firing_id, "mag: authority lost: " .. message)
    end
    for run_id in pairs(state.completion_grace_waiters) do
      local waiter = cancel_completion_grace(run_id)
      if waiter then emit_tool_result_err(waiter.firing_id, "mag: authority lost: " .. message) end
    end
    for run_id, waiters in pairs(state.termination_waiters) do
      take_termination_waiters(run_id)
      for _, waiter in ipairs(waiters) do
        emit_tool_result_err(waiter.firing_id,
          "mag-terminate: MAG authority was lost before terminal confirmation")
      end
    end

    local lost = run_registry:lose_authority(message)
    state.active_runs = run_registry.active_runs
    state.completed_runs = run_registry.completed_runs
    refresh_active_run_id()
    for _, settlement in ipairs(lost.waiter_settlements) do
      emit_await_outcome(settlement.firing_id, settlement.outcome)
    end
    for _, run in ipairs(lost.runs) do settle_request_run(run) end

    return #lost.runs
  end

  local function terminate_active_graph(session_id)
    invalidate_pending_mag_loads(nil)
    for run_id in pairs(state.completion_grace_waiters) do
      cancel_completion_grace(run_id)
    end
    for run_id, waiters in pairs(state.termination_waiters) do
      take_termination_waiters(run_id)
      for _, waiter in ipairs(waiters) do
        emit_tool_result_err(waiter.firing_id,
          "mag-terminate: session ended before canonical terminal confirmation")
      end
    end
    state.graph_status_cooldowns = {}

    session_id = session_id or current_session_id()
    if type(session_id) ~= "string" or session_id == "" then return end
    local ended = run_registry:end_session(session_id)
    state.active_runs = run_registry.active_runs
    state.completed_runs = run_registry.completed_runs
    refresh_active_run_id()

    for _, settlement in ipairs(ended.waiter_settlements) do
      emit_await_outcome(settlement.firing_id, settlement.outcome)
    end
    for _, run_id in ipairs(ended.active_run_ids) do
      emit_as(SOURCE_NAME, "mag", graph_protocol.kill_run { run_id = run_id })
      nefor.log.info("lead-workflow: graph terminated on session-end", { run_id = run_id })
    end
  end

  -- tools.advertise on first <gate>.hello (best-effort; the actor still
  -- works without the gate being up — tests drive tool.invoke envelopes
  -- synthetically).

  local advertised = false

  local MAG_FILE_DESCRIPTION = "MAG source path relative to your MAG workspace: a file name "
    .. "followed by .mag or .magl, like inspect.mag or checks/inspect.mag."

  -- The `file` rule of the MAG source tools, in words; the schema carries the
  -- same rule as a pattern.
  local function mag_file_problem(args)
    local problem = mag.source_name_problem(args.file)
    return problem and ("argument `file` " .. problem) or nil
  end

  -- Replaced in tool_definitions by the fold over the compiled workflow.
  local MAG_APPLY_DECIDE = function() error("mag-apply's decision is not wired", 0) end

  local function lead_workflow_tool_specs()
    return {
      {
        name        = "mag-status",
        permission = "ReadOnly",
        approval = {
          ReadOnly = { decide = "safe", describe = tool.nothing },
          Default = { decide = "safe", describe = tool.nothing },
        },
        display = display_contract("graph status", run_label_field(false), {}, "content", nil, { display_field("state", "result", "$", "structured") }),
        description =
          "Returns the current state of MAG workflow runs: all active runs and recently completed ones, " ..
          "or a single run when run_id is given. It returns immediately; it doesn't wait for runs and " ..
          "isn't intended for polling.",
        parameters  = {
          type = "object",
          additionalProperties = false,
          properties = {
            run_id = {
              type = "string",
              description = "Optional graph run id. Omit to list active runs and recent completed summaries.",
            },
          },
        },
      },
      {
        name        = "mag-await",
        permission = "ReadOnly",
        approval = {
          ReadOnly = { decide = "safe", describe = tool.nothing },
          Default = { decide = "safe", describe = tool.nothing },
        },
        display = display_contract("await run", run_label_field(true), {}, "content", nil, { display_field("outcome", "result", "$", "structured") }),
        description =
          "Waits until a run you started finishes and returns its result. A run finishes only when all " ..
          "its processes exit, so waiting on a run that never ends, such as a server, never returns. " ..
          "Cancelling this wait doesn't stop the run.",
        parameters  = {
          type = "object",
          additionalProperties = false,
          properties = {
            run_id = {
              type = "string",
              description = "Stable opaque run_id returned by a fresh mag-apply dispatch.",
            },
          },
          required = { "run_id" },
        },
      },
      {
        name        = "mag-terminate",
        -- Stopping a run the caller itself started undoes nothing outside it.
        permission = "ReadOnly",
        approval = {
          ReadOnly = { decide = "safe", describe = tool.nothing },
          Default = { decide = "safe", describe = tool.nothing },
        },
        display = display_contract("terminate graph", run_label_field(true), {}, "content", nil, { display_field("outcome", "result", "$", "structured") }),
        description =
          "Stops one active run, identified by run_id, and returns once the run confirms it has stopped. " ..
          "You won't also receive that run's completion notification. If the run doesn't confirm within " ..
          string.format("%g", TERMINATION_CONFIRM_TIMEOUT_MS / 1000) .. " seconds, an error is returned.",
        parameters  = {
          type = "object",
          additionalProperties = false,
          properties = {
            run_id = {
              type = "string",
              description = "Required active graph run id to cancel. No implicit active-run fallback is supported.",
            },
          },
          required = { "run_id" },
        },
      },
      {
        name = "mag-write-file",
        validate = mag_file_problem,
        -- Writes only the caller's own MAG workspace: nothing runs.
        permission = "ReadOnly",
        approval = {
          ReadOnly = { decide = "safe", describe = tool.nothing },
          Default = { decide = "safe", describe = tool.nothing },
        },
        display = display_contract("mag write file", display_field("file", "args", "file", "path"),
          {}, "receipt", "MAG source written", {}),
        description =
          "Writes or edits a MAG source file in your own MAG workspace without running it.\n\n" ..
          "- new_string only: becomes the file's complete contents, creating or replacing the file.\n" ..
          "- old_string and new_string: replaces the single exact occurrence of old_string. If it occurs " ..
          "zero or several times, the file is unchanged and an error is returned.\n\n" ..
          "new_string may be empty. Paths are relative to your workspace, which no other caller can " ..
          "reach through these tools; absolute paths, .. segments and symlinks are rejected.",
        parameters = { type = "object", additionalProperties = false, properties = {
          file = { type = "string", pattern = mag.SOURCE_PATH_PATTERN, description = MAG_FILE_DESCRIPTION },
          new_string = { type = "string", description = "Complete contents or replacement text; may be empty." },
          old_string = { type = "string", description = "Optional non-empty exact text that must occur once." },
        }, required = { "file", "new_string" } },
      },
      {
        name = "mag-preview",
        validate = mag_file_problem,
        permission = "ReadOnly",
        approval = {
          ReadOnly = { decide = "safe", describe = tool.nothing },
          Default = { decide = "safe", describe = tool.nothing },
        },
        display = display_contract("mag preview", display_field("file", "args", "file", "path"),
          {}, "content", nil, { display_field("workflow", "result", "workflow_tree", "text",
            { max_lines = 120, max_bytes = 12000 }) }, "delayed"),
        description =
          "Validates and compiles a MAG source file in your own MAG workspace without running it, " ..
          "and returns the complete node tree the workflow would run. Compilation errors are returned " ..
          "as errors.",
        parameters = { type = "object", additionalProperties = false, properties = {
          file = { type = "string", pattern = mag.SOURCE_PATH_PATTERN, description = "Existing " .. MAG_FILE_DESCRIPTION },
        }, required = { "file" } },
      },
      {
        name = "mag-apply",
        validate = mag_file_problem,
        -- Decided by folding over the compiled workflow (assess_workflow); the
        -- decision function is attached in tool_definitions.
        permission = "ReadOnly",
        approval = {
          ReadOnly = {
            decide = MAG_APPLY_DECIDE,
            describe = "Your approval policy is ReadOnly: shell/script and process nodes whose commands "
              .. "are classified as read-only are permitted; command execution is not prohibited. Commands "
              .. "not established as read-only, or agents with a wider approval policy than yours, are rejected.",
          },
          Default = { decide = MAG_APPLY_DECIDE, describe = tool.nothing },
        },
        display = display_contract("mag apply", display_field("file", "args", "file", "path"),
          {}, "receipt", "MAG graph applied", {
            display_field("status", "result", "status", "status", { omit = "missing" }),
            display_field("run", "result", "run_id", "scalar", { omit = "missing" }),
            display_field("workflow", "result", "workflow_tree", "text",
              { omit = "missing", max_lines = 120, max_bytes = 12000 }),
          }, "delayed"),
        description =
          "Runs MAG code. This is the easiest way to execute it: pass the code as content together " ..
          "with a file name, and this tool writes the file, validates and compiles it, and runs the " ..
          "workflow in one call. If validation or compilation fails, nothing runs and the error is " ..
          "returned.\n\n" ..
          "- file and content: writes content to file, replacing any existing contents, then runs it.\n" ..
          "- file only: runs the workflow already in that file.\n\n" ..
          "After a failed validation or compilation the file keeps what was written, so it can be fixed " ..
          "with a selective edit and run again. A run that finishes within " ..
          string.format("%g", SYNC_COMPLETION_GRACE_MS / 1000) .. " seconds returns its output, or its " ..
          "failure together with the workflow tree. A longer run returns a run_id, the workflow tree, " ..
          "and how its result will reach you.",
        parameters = { type = "object", additionalProperties = false, properties = {
          file = { type = "string", pattern = mag.SOURCE_PATH_PATTERN, description = MAG_FILE_DESCRIPTION },
          content = { type = "string", description = "Optional complete source written to file before running, replacing any existing contents." },
        }, required = { "file" } },
      },
    }
  end

  local function advertise_tools()
    if advertised then return end
    advertised = true
    tool_source.advertise(tool_gate)
  end

  -- MAG tool handlers.
  --
  -- The file tools write, compile, and apply .mag programs through the plugin,
  -- each inside the calling node's own workspace. That workspace's path and the
  -- library shapes are ambient in every model actor's system prompt, so there is no
  -- discovery tool.

  -- Both tools send mag.load. Preview returns the node tree; mag-apply
  -- assesses the compiled artifact before executing it as a fresh run.
  local function begin_mag_load(firing_id, action, args, ws, provenance)
    local graph_name = utf8_prefix.take(args.file:gsub("%.mag$", ""):gsub("/", "-"), 20)
    local run_id = action == "assess" and run_registry:mint_run_id()
      or "mag-load-" .. envelope.uuid_lite()
    local load_id = "mag-load-" .. envelope.uuid_lite()

    state.pending_mag_load[load_id] = {
      action     = action,
      firing_id  = firing_id,
      file       = args.file,
      run_id     = run_id,
      run_name   = graph_name,
      operator_owned = provenance.principal == "operator",
      invocation_kind = action == "assess" and "apply" or action,
      invocation_label = args.file,
      session_id = provenance.session_id,
      dispatcher_id = provenance.dispatcher_id,
      conversation_id = provenance.conversation_id,
      parent_run_id = provenance.invocation and provenance.invocation.run_id,
      creator_policy = provenance.creator_policy,
      creator_call_id = provenance.invocation and provenance.invocation.capability_id,
      creator_actor_id = provenance.invocation and provenance.invocation.actor_id,
      owner_run_id = provenance.owner_run_id,
      deferred_call_id = provenance.owner_run_id and provenance.deferred_reply
        and provenance.invocation.capability_id or nil,
      request_ids = provenance.request_ids,
      mag_authority_generation = provenance.mag_authority_generation,
    }

    local admitted = envelope.checked_emit_as(SOURCE_NAME, "mag", mag.compile_request(load_id, ws, args.file,
      module_roots_for(ws), project_build))
    if not admitted then
      state.pending_mag_load[load_id] = nil
      emit_tool_result_err(firing_id, "MAG compile request could not be published")
      return nil
    end
    return state.pending_mag_load[load_id]
  end


  -- Invalidate file-based compile handshakes as one state transition. A firing
  -- id removes only that invocation's load; nil clears every pending file load
  -- at the session boundary. Once removed, both late mag.loaded and mag.error
  -- are uncorrelated no-ops and cannot submit or settle the source again.
  invalidate_pending_mag_loads = function(firing_id)
    local hit = false
    for load_id, pending in pairs(state.pending_mag_load) do
      if firing_id == nil or pending.firing_id == firing_id then
        state.pending_mag_load[load_id] = nil
        if pending.cancel_assessment then pending.cancel_assessment() end
        hit = true
      end
    end
    return hit
  end

  local function async_run_ack(pending, body)
    local message
    if pending.operator_owned then
      message = "Program submitted to the MAG actor kernel. Use mag-await with this run_id for the terminal result."
    elseif pending.dispatcher_id == nil then
      message = "Program submitted to the MAG actor kernel. This acknowledgment is not " ..
        "completion; stop this turn and wait for the normal owner-scoped completion " ..
        "notification. Do not call mag-status merely to wait. Synchronously terminal " ..
        "sibling findings remain usable. Compose dependent work into one MAG graph or bounded " ..
        "operation when it must continue within one workflow."
    else
      message = "Program submitted to the MAG actor kernel. This acknowledgment is not " ..
        "completion. Use mag-await with this run_id when dependent work requires the terminal " ..
        "result; do not poll mag-status. Synchronously terminal sibling findings remain usable."
    end
    return {
      status = "executing",
      run_id = pending.run_id,
      run_name = pending.run_name,
      hash = body.hash,
      engine = "mag-kernel",
      workflow_tree = pending.workflow_tree,
      message = message,
    }
  end

  local function expire_completion_grace(run_id)
    local waiter = state.completion_grace_waiters[run_id]
    if not waiter then return false end
    state.completion_grace_waiters[run_id] = nil
    local run = state.active_runs[run_id]
    if run and run.deferred_call_id then run.deferred_acknowledged = true end
    emit_tool_result_ok(waiter.firing_id, waiter.ack, "async")
    return true
  end

  begin_completion_grace = function(run, ack)
    local waiter = { firing_id = run.dispatch_firing_id, ack = ack }
    state.completion_grace_waiters[run.run_id] = waiter
    local schedule = grace_scheduler or default_grace_scheduler
    waiter.cancel_timer = schedule(SYNC_COMPLETION_GRACE_MS, function()
      expire_completion_grace(run.run_id)
    end)
  end

  cancel_completion_grace = function(run_id)
    local waiter = state.completion_grace_waiters[run_id]
    if not waiter then return nil end
    state.completion_grace_waiters[run_id] = nil
    if type(waiter.cancel_timer) == "function" then waiter.cancel_timer() end
    return waiter
  end

  local function cancel_completion_grace_by_firing(firing_id)
    for run_id, waiter in pairs(state.completion_grace_waiters) do
      if waiter.firing_id == firing_id then
        cancel_completion_grace(run_id)
        return true
      end
    end
    return false
  end

  -- Validate and submit one loaded file artifact through the standard active-run
  -- channel, so lifecycle/control/rendering/archival/cleanup have one owner.
  submit_loaded_run = function(pending, body, error_prefix)
    local decoded, decode_error = mag.decode_artifact(body.artifact)
    local function reject(message)
      emit_tool_result_err(pending.firing_id, message)
      return false
    end
    if not decoded or decoded.kind ~= "program" then
      return reject(error_prefix .. ": " .. tostring(decode_error or "requires a program envelope"))
    end
    local modification = decoded.modification
    local inventory = mag.actor_inventory(decoded)
    if not validate_factories(inventory, pending.firing_id) then return false end
    local terminal_id, result_err = result_boundary(modification)
    if not terminal_id then return reject(error_prefix .. ": " .. result_err) end
    local resolved, snapshot = pcall(resolve_model_snapshot)
    if not resolved then return reject(error_prefix .. ": model snapshot resolver failed: " .. tostring(snapshot)) end
    local snapshot_error
    snapshot, snapshot_error = model_snapshot.copy(snapshot)
    if snapshot == nil then return reject(error_prefix .. ": invalid model snapshot: " .. tostring(snapshot_error)) end
    local overlay = compose_agent_params(inventory, pending.session_id, pending.run_id,
      modification.nodes)
    local exec = graph_protocol.execute {
      id = pending.run_id, run_id = pending.run_id,
      run_name = pending.run_name, session_id = pending.session_id, parent_run_id = pending.parent_run_id,
      principal = "subagent", invocation_kind = pending.invocation_kind,
      invocation_label = pending.invocation_label, conversation_id = pending.conversation_id,
      artifact = body.artifact, model_snapshot = snapshot,
    }
    if next(overlay) ~= nil then exec.params_overlay = overlay end
    local owner_resume
    if pending.dispatcher_id ~= nil and not pending.deferred_call_id then
      local owner_actor_id, replacements = pending.dispatcher_id:gsub("%.run%-tool$", ".llm")
      owner_resume = { run_id = pending.owner_run_id,
        actor_id = replacements == 1 and owner_actor_id or nil,
        conversation_id = pending.conversation_id }
    end
    local run = register_active_run(pending.run_id, inventory, terminal_id,
      pending.firing_id, pending.run_name, pending.session_id, pending.dispatcher_id,
      owner_resume, pending.request_ids)
    run.operator_owned = pending.operator_owned
    run.deferred_call_id = pending.deferred_call_id
    run.deferred_parent_run_id = pending.deferred_call_id and pending.owner_run_id or nil
    run.logical_nodes = modification.nodes or {}
    run.routes = modification.routes or {}
    run.workflow_tree = pending.workflow_tree or mag.workflow_tree(run.logical_nodes)
    run.invocation_label = pending.invocation_label or pending.run_name
    run.invocation_kind = pending.invocation_kind
    begin_completion_grace(run, async_run_ack(pending, body))
    local admitted, err = envelope.checked_emit_as(SOURCE_NAME, "mag", exec)
    if not admitted then
      handle_mag_pre_start_error({ in_reply_to = exec.id, message = "Execute not published: " .. tostring(err) })
      return false
    end
    return true
  end

  -- Only the standalone composition selects a yielding classifier. Resume the
  -- same fold on the owner's completion turn; never pump the bus from Lua.
  local function assess_loaded(load_id, pending, decoded, approvals, finish)
    if not async_assessment then
      finish(assess_workflow(pending.creator_policy, decoded, approvals))
      return
    end
    local thread = coroutine.create(function()
      return assess_workflow(pending.creator_policy, decoded, approvals)
    end)
    local function step(status, diagnostic)
      while state.pending_mag_load[load_id] == pending do
        pending.cancel_assessment = nil
        local ok, result, detail = coroutine.resume(thread, status, diagnostic)
        if not ok then finish(nil, tostring(result)); return end
        if coroutine.status(thread) == "dead" then finish(result, detail); return end
        if type(result) ~= "function" then finish(nil, "invalid classifier continuation"); return end
        local started, cancel = pcall(result, step)
        if started then
          pending.cancel_assessment = cancel
          return
        end
        -- Admission failures enter the same node-level unavailable path as
        -- asynchronous outcomes. No retry or alternate backend is selected.
        status, diagnostic = "unavailable", tostring(cancel)
      end
    end
    step()
  end

  -- A correlated mag.loaded reply can finish a preview or an assessment.
  local function resume_pending_load(body)
    local load_id = body.in_reply_to
    local pending = type(load_id) == "string" and state.pending_mag_load[load_id] or nil
    if not pending or pending.assessing then return end
    if pending.action == "assess" then pending.assessing = true
    else state.pending_mag_load[load_id] = nil end

    local artifact = body.artifact
    local decoded, decode_error = mag.decode_artifact(artifact)
    if not decoded then
      state.pending_mag_load[load_id] = nil
      emit_tool_result_err(pending.firing_id,
        "mag " .. pending.action .. ": " .. tostring(decode_error))
      return
    end

    local workflow_tree = mag.workflow_tree(decoded.modification.nodes)
    pending.workflow_tree = workflow_tree

    if pending.action == "preview" then
      emit_tool_result_ok(pending.firing_id, {
        workflow_tree = workflow_tree,
      })
      return
    end

    -- The decision for a mag-apply call: fold over the compiled workflow under
    -- the caller's policy, keep the compiled artifact on the call, and answer.
    -- If the gate lets the call run, execute submits exactly this artifact.
    if pending.action == "assess" then
      assess_loaded(load_id, pending, decoded, body.factory_approvals, function(result, reason)
        state.pending_mag_load[load_id] = nil
        local call = pending.call
        pending.call = nil
        if result == nil then
          -- Failing to assess is an error for the call, never a decision.
          emit_tool_result_err(pending.firing_id, "mag-apply: " .. reason)
          return
        end
        call.assessed = { pending = pending, body = body }
        call.decided(result, reason)
      end)
    end
  end

  -- A `mag.error` reply to an in-flight load: the compiler rejected the
  -- program. Fail the firing with the compiler's message so the lead can fix
  -- the source and retry.
  local function fail_pending_load(body)
    local load_id = body.in_reply_to
    local pending = type(load_id) == "string" and state.pending_mag_load[load_id] or nil
    if not pending or pending.assessing then return end
    state.pending_mag_load[load_id] = nil
    nefor.log.error("lead-workflow: MAG compilation failed", { message = tostring(body.message) })
    emit_tool_result_err(pending.firing_id,
      "compilation failed:\n" .. tostring(body.message))
  end

  -- The workspace of the calling node, from the provenance the kernel stamped on
  -- the call: its key's folder, then the logical node that contains the calling
  -- actor.
  local function caller_workspace(provenance)
    -- TODO: Remove this exception, the only caller-specific branch in workspace
    -- resolution. The agentic loop starts the lead's turn as a new short-lived
    -- run per user message, so its run id changes every turn and the general
    -- "run folder + calling node path" rule would lose its files between turns.
    -- Make the lead an ordinary long-lived looping workflow (or otherwise give
    -- it a stable run identity, recording its turn run as the parent of the runs
    -- it dispatches) so it resolves like every other calling node and the
    -- hardcoded folder name disappears.
    -- Operator apply keeps the same source workspace without becoming a lead call.
    if provenance.principal == "lead" or provenance.principal == "operator" then
      local ws = workspace_store.lead_workspace(provenance.session_id)
      if not ws then return nil, "no data root available" end
      return ws
    end
    local invocation = provenance.invocation
    if type(invocation) ~= "table" then
      return nil, "a delegated caller's workspace requires invocation provenance"
    end
    local run = run_registry:get(invocation.run_id)
    if not run or run.session_id ~= provenance.session_id then
      return nil, "the calling node's run is not known: " .. tostring(invocation.run_id)
    end
    return node_workspace(provenance.session_id, run, invocation)
  end

  local function mag_workspace(firing_id, args, metadata, tool_name, direct_principal)
    local provenance, provenance_error = resolve_invocation(metadata, direct_principal or "lead")
    if not provenance then
      emit_tool_result_err(firing_id, tool_name .. ": " .. provenance_error)
      return nil
    end
    local ws, ws_err = caller_workspace(provenance)
    if not ws then
      emit_tool_result_err(firing_id, tool_name .. ": workspace unavailable: " .. tostring(ws_err))
      return nil
    end
    local _, path_error = workspace_store.resolve_file(ws, args.file)
    if path_error then
      emit_tool_result_err(firing_id, tool_name .. ": " .. path_error)
      return nil
    end
    return ws, provenance
  end

  local function mag_write_file(firing_id, args, metadata)
    local ws = mag_workspace(firing_id, args, metadata, "mag-write-file")
    if not ws then return end
    local receipt, error = workspace_store.write_file(ws, args.file, args.new_string, args.old_string)
    if not receipt then
      emit_tool_result_err(firing_id, "mag-write-file: " .. tostring(error))
    else
      if receipt.operation == "overwritten" then
        receipt.message = "Overwrote the entire file with the provided content."
      end
      emit_tool_result_ok(firing_id, receipt)
    end
  end

  -- An existing source file compiles as its workspace's project. A workspace is
  -- created by its first write, so a missing one is only a missing file.
  local function existing_source(ws, file)
    local _, missing = workspace_store.require_file(ws, file)
    if missing then return nil, missing end
    return workspace_store.ensure_project(ws)
  end

  local function mag_preview(firing_id, args, metadata)
    local ws, provenance = mag_workspace(firing_id, args, metadata, "mag-preview")
    if not ws then return end
    local _, error = existing_source(ws, args.file)
    if error then emit_tool_result_err(firing_id, "mag-preview: " .. error); return end
    begin_mag_load(firing_id, "preview", args, ws, provenance)
  end

  -- TODO: Reconsider live workflow modification in favor of resuming workflows
  -- with completed-node outputs. Live modification is not sufficiently supported
  -- and may be removed; this tool deliberately exposes only fresh dispatches.
  --
  -- mag-apply runs in three steps, in the order every tool call takes:
  --   prepare  writes `content` to the file (or checks that the file exists);
  --   decide   compiles the file and folds over the compiled workflow's nodes
  --            under the caller's approval policy (assess_workflow);
  --   execute  runs the artifact the decision was made on.
  -- A file written by prepare stays when the gate then refuses the call, so
  -- the author can fix it and apply again.
  --
  -- The three steps of one call use one workspace, the calling node's own:
  -- prepare resolves it once and keeps it on the call, the decision compiles
  -- the file there, and execute runs the artifact that compile produced.
  -- receive_msg admits only the configured gate's transport. For MAG calls,
  -- bind its forwarded outer id and actor to the kernel-issued invocation.
  local function applying_creator(body)
    local policy
    if body.invocation ~= nil then
      local stamped, err = chat_emitter.validate_gate_invocation(body, current_session_id())
      if not stamped then return nil, err end
      policy = stamped.creator_policy
    elseif body.operator_ingress == true then
      policy = "Default"
    else
      return nil, "missing authenticated creator"
    end
    if body.approval_policy ~= policy then return nil, "gate policy contradicts the creator's declaration" end
    return policy
  end

  local function mag_apply_prepare(firing_id, args, metadata, call)
    local creator_policy, problem = applying_creator(call.request)
    if not creator_policy then return emit_tool_result_err(firing_id, "mag-apply: " .. problem) end
    -- Successful admission without a kernel invocation is explicit operator ingress,
    -- not the direct-file helper's lead fallback.
    local direct_principal = call.request.invocation == nil and "operator" or nil
    local ws, provenance = mag_workspace(firing_id, args, metadata, "mag-apply", direct_principal)
    if not ws then return end
    provenance.creator_policy = creator_policy
    provenance.mag_authority_generation = state.mag_authority_generation
    local _, source_error
    if args.content ~= nil then
      _, source_error = workspace_store.write_file(ws, args.file, args.content)
    else
      _, source_error = existing_source(ws, args.file)
    end
    if source_error then
      emit_tool_result_err(firing_id, "mag-apply: " .. source_error)
      return
    end
    call.workspace = { path = ws, provenance = provenance }
  end

  local function mag_apply_assess(firing_id, args, _metadata, call)
    local workspace = call.workspace
    if workspace == nil then
      emit_tool_result_err(firing_id, "mag-apply: this call was not prepared")
      return
    end
    local pending = begin_mag_load(firing_id, "assess", args, workspace.path, workspace.provenance)
    if not pending then return end
    pending.call = call
  end

  -- Runs only what the gate approved: the artifact assess_workflow saw. A call
  -- that was never assessed has nothing to run.
  local function mag_apply(firing_id, _args, _metadata, call)
    local assessed = call and call.assessed or nil
    if assessed == nil then
      emit_tool_result_err(firing_id, "mag-apply: this call was not approved by the tool gate")
      return
    end
    call.assessed = nil
    if current_session_id() ~= assessed.pending.session_id then
      emit_tool_result_err(firing_id, "mag-apply: the session that approved this workflow has ended")
      return
    end
    if assessed.pending.mag_authority_generation ~= state.mag_authority_generation then
      emit_tool_result_err(firing_id,
        "mag-apply: MAG execution authority was lost after this call was prepared; the workflow was not started")
      return
    end
    local request, pending = call.request, assessed.pending
    local policy, err = applying_creator(request)
    local inv = request.invocation
    if policy ~= pending.creator_policy or (inv and inv.run_id) ~= pending.parent_run_id
        or (inv and inv.capability_id) ~= pending.creator_call_id or (inv and inv.actor_id) ~= pending.creator_actor_id then
      return emit_tool_result_err(firing_id, "mag-apply: " .. (err or "creator changed since assessment"))
    end
    submit_loaded_run(assessed.pending, assessed.body, "mag apply")
  end

  local TOOL_HANDLERS = {
    ["mag-status"]     = graph_status,
    ["mag-await"]      = await_run,
    ["mag-terminate"]  = terminate_graph,
    ["mag-write-file"] = mag_write_file,
    ["mag-preview"]    = mag_preview,
    ["mag-apply"]      = mag_apply,
  }

  local function invoke_owned_handler(handler, firing_id, args, body, call)
    local previous_invocation = current_invocation
    local invocation = { id = firing_id }
    current_invocation = invocation
    local ok, err = pcall(handler, firing_id, args, {
      caller_id = body.caller_id,
      from = body.from,
      invocation = body.invocation,
    }, call)
    current_invocation = previous_invocation
    if ok then return end
    -- Only the local encoding boundary and typed engine admission errors are
    -- expected here. Trusted invariant failures still escape to the actor boundary.
    local error_kind
    if type(err) == "table" and err.tag == publication_failure then
      error_kind = "publication_failed"
    else
      error_kind = nefor.engine.error_kind and nefor.engine.error_kind(err)
    end
    if error_kind == nil then error(err, 0) end
    invalidate_pending_mag_loads(firing_id)
    run_registry:detach_waiter(firing_id)
    cancel_completion_grace_by_firing(firing_id)
    for run_id, waiters in pairs(state.termination_waiters) do
      for index = #waiters, 1, -1 do
        local waiter = waiters[index]
        if waiter.firing_id == firing_id then
          if type(waiter.cancel_timer) == "function" then waiter.cancel_timer() end
          table.remove(waiters, index)
        end
      end
      if #waiters == 0 then state.termination_waiters[run_id] = nil end
    end
    if not invocation.settled then
      emit_tool_result_err(firing_id,
        "lead-workflow: invocation publication failed; prior effects are unknown (" .. error_kind .. ")")
    end
  end

  -- Handlers keep firing-id addressing so deferred settlement (run
  -- completion, termination confirmation) can resolve later by id.
  local function tool_definitions()
    local function owned(handler)
      return function(args, call)
        invoke_owned_handler(handler, call.id, args, {
          caller_id = call.request.caller_id,
          from = call.request.from,
          invocation = call.request.invocation,
        }, call)
      end
    end
    local definitions = {}
    for _, spec in ipairs(lead_workflow_tool_specs()) do
      spec.execute = owned(assert(TOOL_HANDLERS[spec.name], spec.name))
      spec.prepare = tool.nothing
      if spec.name == "mag-apply" then
        spec.prepare = owned(mag_apply_prepare)
        local assess = owned(mag_apply_assess)
        -- Answered when the compile reply arrives (resume_pending_load); a
        -- failed compile ends the call with the compiler's message instead.
        local function decide(args, call)
          assess(args, call)
          return tool.deferred
        end
        spec.approval.ReadOnly.decide = decide
        spec.approval.Default.decide = decide
      end
      definitions[#definitions + 1] = tool.define(spec)
    end
    return definitions
  end

  local function make_tool_source()
    return tool.source { name = SOURCE_NAME, tools = tool_definitions(), emit = emit_tool_result, propagate_errors = true }
  end

  local function configure_approval(settings)
    if type(settings) ~= "table" or type(settings.decide_capability) ~= "function" then
      return invalid("decide_capability must be a function")
    end
    decide_capability = settings.decide_capability
    return true
  end

  local function configure(settings)
    local build, err = mag.project_build_options(settings.project_build)
    if err then return invalid(err.message) end
    local roots = settings.dependency_module_roots
    if roots == nil then roots = {} end
    if type(roots) ~= "table" then return invalid("dependency_module_roots must be a list") end
    local count = 0
    for key, value in pairs(roots) do
      if type(key) ~= "number" or key % 1 ~= 0 or key < 1 or key > #roots
          or type(value) ~= "string" or value == "" then
        return invalid("dependency_module_roots must be a dense list of non-empty strings")
      end
      count = count + 1
    end
    if count ~= #roots then return invalid("dependency_module_roots must be a dense list") end
    if settings.compose_context ~= nil and type(settings.compose_context) ~= "function" then
      return invalid("compose_context must be a function")
    end
    if settings.agent_system ~= nil and (type(settings.agent_system) ~= "string" or settings.agent_system == "") then
      return invalid("agent_system must be a non-empty string")
    end
    if settings.resolve_model_snapshot ~= nil and type(settings.resolve_model_snapshot) ~= "function" then
      return invalid("resolve_model_snapshot must be a function")
    end
    if workspace_store == nil or settings.sessions_root ~= nil then
      local store, workspace_err = mag.new { sessions_root = settings.sessions_root }
      if workspace_err then return invalid(workspace_err.message) end
      workspace_store = store
    end
    project_build = build
    dependency_module_roots = copy_roots(roots)
    compose_context = settings.compose_context
    agent_system = settings.agent_system
    resolve_model_snapshot = settings.resolve_model_snapshot or resolve_model_snapshot
    return true
  end

  if type(opts.resolve_model_snapshot) ~= "function" then
    return invalid("resolve_model_snapshot must be a function")
  end
  local approved, approval_err = configure_approval(opts)
  if not approved then return nil, approval_err end
  local configured, err = configure(opts)
  if not configured then return nil, err end
  opts = nil
  local initial_decide_capability = decide_capability
  local initial_resolve_model_snapshot = resolve_model_snapshot
  tool_source = make_tool_source()

  local function handle_tool_invoke(body)
    tool_source.invoke(body)
  end

  local function mark_user_terminated_runs(body)
    if body.scope == "one" then
      run_registry:mark_terminating(body.run_id, "user-tui-termination")
      return
    end
    if body.scope ~= "all" then return end
    local ids = {}
    for run_id in pairs(state.active_runs) do ids[#ids + 1] = run_id end
    table.sort(ids)
    for _, run_id in ipairs(ids) do
      run_registry:mark_terminating(run_id, "user-tui-termination")
      emit_as(SOURCE_NAME, "mag", graph_protocol.kill_run { run_id = run_id })
    end
  end

  local active_session
  local function receive_msg(entry, before_attachment)
    local ok, decoded = pcall(json_decode.owned, entry.payload)
    if not ok or type(decoded) ~= "table" or type(decoded.body) ~= "table" then return end
    terminal_history.observe(entry, decoded)
    if entry.historical or (entry.origin == "step" and entry.target ~= nil) then return end
    local body = decoded.body
    local kind = body.kind
    if not before_attachment and not entry.historical and entry.target == nil
        and decoded.type == "event" and decoded.from == "engine" and entry.origin == "engine"
        and body.plugin == "mag" and (kind == engine_protocol.plugin_process_terminated.kind
          or kind == engine_protocol.plugin_transport_failed.kind or kind == engine_protocol.plugin_delivery_lost.kind) then
      reconcile_mag_authority_loss("MAG transport capability was lost; accepted outcomes are unknown")
      return
    end
    -- Catch-up can supply readiness but must not reissue tool commands.
    if before_attachment and (kind == prepare_kind or kind == invoke_kind or kind == cancel_kind) then return end
    local control = replay.bus_control(entry, decoded)
    if control == session_protocol.session_start.kind then
      active_session = body
      return
    elseif control == session_protocol.session_end.kind then
      if replay.same_session(active_session, body) then
        active_session = nil
        terminate_active_graph(body.session_id)
      end
      return
    end

    if kind == prepare_kind or kind == invoke_kind or kind == cancel_kind then
      if decoded.type ~= "event" or decoded.from ~= tool_gate or (entry.origin ~= "step" and entry.origin ~= tool_gate) then return end
    elseif kind == graph_protocol.loaded.kind or kind == graph_protocol.hello.kind
        or kind == graph_protocol.error.kind or kind == graph_protocol.run_result.kind then
      -- Correlation identifies the run or load, not who may settle it.
      if decoded.from ~= "mag" or (entry.origin ~= "step" and entry.origin ~= "mag") then return end
    end

    -- Tool invocations from the gate.
    if kind == invoke_kind then
      handle_tool_invoke(body)
      return
    end

    -- The gate asks what a call means before it decides whether to run it.
    if kind == prepare_kind then
      tool_source.prepare(body)
      return
    end

    if kind == chat_protocol.workflows_terminate_requested.kind then
      if decoded.from ~= "nefor-tui" then return end
      mark_user_terminated_runs(body)
      return
    end

    -- The TUI's exit broadcast must also reach detached runs: they can
    -- still be live when agentic-loop has no active lead turn to interrupt.
    if kind == chat_protocol.interrupt_all.kind then
      interrupt_active_runs()
      return
    end

    -- Gate-forwarded cancel addresses the source's inner firing id.
    if kind == cancel_kind then
      tool_source.cancel(body)
      if run_registry:detach_waiter(body.id) then return end
      for run_id, waiters in pairs(state.termination_waiters) do
        for index, waiter in ipairs(waiters) do
          if waiter.firing_id == body.id then
            if type(waiter.cancel_timer) == "function" then waiter.cancel_timer() end
            table.remove(waiters, index)
            if #waiters == 0 then state.termination_waiters[run_id] = nil end
            return
          end
        end
      end
      cancel_completion_grace_by_firing(body.id)
      invalidate_pending_mag_loads(body.id)
      interrupt_run_by_dispatch_firing(body.id)
      return
    end

    -- Refresh the registry before file-load validation consumes a loaded artifact.
    if kind == graph_protocol.loaded.kind then capture_kernel_factories(body) end

    -- MAG kernel path.
    -- mag.hello advertises the factory registry at plugin startup — the startup
    -- validation snapshot.
    if kind == graph_protocol.hello.kind then
      capture_kernel_factories(body)
      return
    end
    -- mag.loaded is the load-reply half of the synchronous handshake: refresh
    -- the registry, then finish the pending preview or assessment.
    if kind == graph_protocol.loaded.kind then
      resume_pending_load(body)
      return
    end
    if (kind == ncp_protocol.delivery_failed.kind and body.peer ~= "mag")
        or ((kind == engine_protocol.plugin_transport_failed.kind or kind == engine_protocol.plugin_delivery_lost.kind)
          and body.plugin ~= "mag") then
      local peer = body.plugin
      if kind == ncp_protocol.delivery_failed.kind then peer = body.peer end
      -- Select the failed destination, not the actor reporting failure.
      -- The example agent's surviving MAG loop correlates gate loss in bus order.
      if ordered_gate_loss and peer == tool_gate then
        -- A closed writer is followed by the broker's ordered loss fact.
        -- The egress diagnostic may describe an already-admitted prefix.
        if entry.origin == "engine" or body.error_kind == "unavailable"
            or body.error_kind == "writer_closed" then return end
      end
      local peer_invoke_kind = tool_delivery_invocations[peer]
      if not peer_invoke_kind then return end
      local identified = false
      if kind == ncp_protocol.delivery_failed.kind and body.extent == "none" then
        for _, correlation in ipairs(body.correlations or {}) do
          -- Source and id are supplied by the failed egress, never parsed from
          -- opaque actor identities. The gate owns inner-to-outer rewriting.
          if correlation.kind == peer_invoke_kind
              and type(correlation.id) == "string" then
            identified = true
            emit_as(peer, nil, tool_protocol.result { id = correlation.id,
              error = "Invocation was not delivered; earlier effects are unknown" })
          end
        end
      end
      if not identified then
        al.capability_lost(peer,
          "Capability delivery failed; accepted outcomes are unknown")
        -- Do not invent run terminals while the MAG authority survives.
        interrupt_active_runs()
      end
      return
    end
    if kind == ncp_protocol.delivery_failed.kind and body.peer == "mag" then
      -- Enqueue can see the closed writer before the broker drains already
      -- received terminals and publishes the transport failure. A normal
      -- process exit instead settles through composition's termination path.
      if body.error_kind == "writer_closed" then return end
      if body.extent == "none" then
        local identified = false
        for _, correlation in ipairs(body.correlations or {}) do
          local rejection = { in_reply_to = correlation.id, message = body.message }
          if type(correlation.id) == "string" and (correlation.kind == graph_protocol.host_input.kind
              or correlation.kind == graph_protocol.apply.kind
              or correlation.kind == graph_protocol.execute.kind or correlation.kind == graph_protocol.load.kind
              or correlation.kind == graph_protocol.build.kind) then identified = true end
          if correlation.kind == graph_protocol.execute.kind then
            handle_mag_pre_start_error(rejection)
          elseif correlation.kind == graph_protocol.load.kind or correlation.kind == graph_protocol.build.kind then
            fail_pending_load(rejection)
          end
        end
        if not identified then
          reconcile_mag_authority_loss("MAG delivery outcome cannot be correlated; accepted effects are unknown")
        end
      else
        reconcile_mag_authority_loss("MAG delivery failed; accepted effects are unknown")
      end
      return
    end

    -- mag.error may reject either an in-flight load or a submitted execute
    -- before begin_run. The load owners consume their correlations first; a
    -- queued registry entry retains an admission rejection, not an invented
    -- executor result; its grace timer cannot emit a false executing acknowledgment.
    if kind == graph_protocol.error.kind then
      if handle_mag_pre_start_error(body) then return end
      fail_pending_load(body)
      return
    end
    if kind == graph_protocol.run_result.kind then
      handle_mag_run_result(body)
      return
    end
    if kind == graph_protocol.deferred_reply_received.kind then
      local delivered = state.deferred_receipts[body.id]
      if not delivered then return end
      state.deferred_receipts[body.id] = nil
      if body.accepted ~= true then
        settle_undeliverable_completion(delivered, "Kernel rejected detached completion delivery")
      else
        delivered.deferred_accepted = true
        if not state.active_runs[delivered.deferred_parent_run_id] then settle_request_run(delivered) end
      end
      return
    end
    if kind == graph_protocol.actor_resumed.kind then
      local owner = run_registry:get(body.run_id)
      for _, delivered in ipairs(owner and owner.owner_delivery_from or {}) do
        if not delivered.owner_delivery_acked and delivered.owner_resume.actor_id == body.actor_id then
          -- The kernel serializes resume receipts for each run/actor pair.
          delivered.owner_delivery_acked = true
          if body.accepted ~= true then
            settle_undeliverable_completion(delivered, "Kernel rejected detached completion delivery to its owner")
          end
          break
        end
      end
      return
    end
    -- Kernel actor lifecycle: keep the tracked run's node statuses at the same
    -- truth the chat surface's live panel tracks, so mag-status and the
    -- run-result block report done/killed rather than dispatch-time pending.
    if kind == graph_protocol.run_started.kind then
      mark_mag_run_started(body)
      return
    end
    -- The same declarations the sidebar folds: a run's logical nodes grow as
    -- templates materialize, and a workspace follows its node's path.
    if kind == graph_protocol.nodes_declared.kind then
      local run = mag_event_run(body)
      if run and type(body.nodes) == "table" then
        run.logical_nodes = run_projection.merge_declared(run.logical_nodes, body.nodes)
      end
      return
    end
    if kind == graph_protocol.actor_spawned.kind then
      mark_mag_actor(body, "pending")
      return
    end
    if kind == graph_protocol.actor_ready.kind then
      mark_mag_actor(body, "ready")
      return
    end
    if kind == graph_protocol.actor_busy.kind then
      mark_mag_actor(body, "running")
      return
    end
    if kind == graph_protocol.actor_idle.kind then
      mark_mag_actor(body, "done")
      return
    end
    if kind == graph_protocol.actor_killed.kind then
      -- Teardown after a successful completion (reason "run_complete") is
      -- bookkeeping, not death: mag-status/result blocks report done. All
      -- other reasons (mid-run kill, run_failed, kill_run, session reap)
      -- report killed as before.
      mark_mag_actor(body, body.reason == "run_complete" and "done" or "killed")
      return
    end
    if kind == graph_protocol.run_complete.kind then
      mark_mag_run_complete(body)
      return
    end

    -- Unrelated hellos must not consume the one advertisement.
    if kind == gate_hello then
      advertise_tools()
      return
    end
  end

  local function install() end

  local function cancel_request(request_id, _err)
    local count = 0
    for _, pending in pairs(state.pending_mag_load) do
      for _, id in ipairs(pending.request_ids or {}) do
        if id == request_id then
          invalidate_pending_mag_loads(pending.firing_id)
          count = count + 1
          break
        end
      end
    end
    for run_id, run in pairs(state.active_runs) do
      for _, owned_request_id in ipairs(run.request_ids or {}) do
        if owned_request_id == request_id then
          run_registry:mark_terminating(run_id, "request-failed")
          emit_as(SOURCE_NAME, "mag", graph_protocol.interrupt_run {
            run_id = run_id,
            terminate = true,
          })
          count = count + 1
          break
        end
      end
    end
    return count
  end

  local M = {
    interrupt_active_runs = interrupt_active_runs,
    name        = "lead-workflow",
    receive_msg = receive_msg,
    read_imported = true,
    when_terminal_projection_ready = terminal_history.when_ready,
    send_msg    = function(_) end,

    install = install,
    cancel_request = cancel_request,
    reconcile_mag_authority_loss = reconcile_mag_authority_loss,

    assess_workflow = assess_workflow,
    source = tool_source,

  }

  if test_hooks then
    M._internals = {
        configure = configure,
        configure_approval = configure_approval,
        tool_source = tool_source,
        state = state,
        SOURCE_NAME = SOURCE_NAME,
        -- Direct handler hooks for the test driver. Tests fire envelopes
        -- through receive_msg; these helpers exist only when the test
        -- needs to skip the wire-decode boilerplate.
        handle_tool_invoke    = handle_tool_invoke,
        terminate_active_graph = terminate_active_graph,
        register_active_run = register_active_run,
        summarize_run = summarize_run,
        graph_status = graph_status,
        terminate_graph = terminate_graph,
        run_registry = run_registry,
        await_run = await_run,
        graph_status_cooldown_limit = GRAPH_STATUS_COOLDOWN_LIMIT,
        sync_completion_grace_ms = SYNC_COMPLETION_GRACE_MS,
        expire_completion_grace = expire_completion_grace,
        set_grace_scheduler = function(scheduler)
          grace_scheduler = scheduler
        end,
        termination_confirm_timeout_ms = TERMINATION_CONFIRM_TIMEOUT_MS,
        expire_termination_waiter = expire_termination_waiter,
        set_termination_scheduler = function(scheduler)
          termination_scheduler = scheduler
        end,
        set_monotonic_now_ms = function(now_fn)
          monotonic_now_ms = now_fn or function()
            if type(nefor.now_ms) == "function" then return nefor.now_ms() end
            return nil
          end
        end,
        set_graph_status_now = function(now_fn)
          graph_status_now = now_fn or os.time
        end,
        reset = function()
          state.active_run_id = nil
          run_registry:reset()
          state.active_runs = run_registry.active_runs
          state.completed_runs = run_registry.completed_runs
          state.graph_status_cooldowns = {}
          graph_status_now = os.time
          state.kernel_factories = {}
          state.factory_approvals = {}
          invalidate_pending_mag_loads(nil)
          for run_id in pairs(state.completion_grace_waiters) do
            cancel_completion_grace(run_id)
          end
          state.completion_grace_waiters = {}
          state.deferred_receipts = {}
          grace_scheduler = nil
          for run_id in pairs(state.termination_waiters) do
            take_termination_waiters(run_id)
          end
          state.termination_waiters = {}
          termination_scheduler = nil
          state.mag_authority_lost = false
          monotonic_now_ms = function()
            if type(nefor.now_ms) == "function" then return nefor.now_ms() end
            return nil
          end
          dependency_module_roots = {}
          project_build = nil
          agent_system = nil
          compose_context = nil
          tool_source = make_tool_source()
          resolve_model_snapshot = initial_resolve_model_snapshot
          decide_capability = initial_decide_capability
          advertised = false
        end,
    }
  end

  return M
end

return { new = new }
