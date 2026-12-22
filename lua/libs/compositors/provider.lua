-- Bind provider wire translation to the composition’s conversation state without coupling it to
-- a specific provider process.

local tool_protocol = require("nefor.tool_protocol")
local chat_protocol = require("nefor.chat_protocol")
local conversation_protocol = require("nefor.conversation_protocol")
local account_usage = require("nefor.account_usage_protocol")
local provider_accounts = require("libs.compositors.provider-accounts")
local provider_protocol = require("nefor.provider_protocol")
local replay = require("libs.sessions.replay")
local session_protocol = require("nefor.session_protocol")
local event = require("core.event")
local json_lines_plugin = require("libs.json-lines-plugin")
local M = {}
local json_data = require("nefor.json_copy")
local error_value = require("nefor.error")
local tool = require("libs.tool")
local tool_approval = require("nefor.tool_approval")

-- `opts`:
--
--   translator (required) — selected provider translator factory
--     (name, { tool_gate }) -> translator.
--
--   selected_provider (required) — a function returning the currently
--     selected provider name for providerless effort changes.
--
--   conversations — a context reader. Supply libs.provider-history to fold
--     the ordered bus prefix into a private history, or another reader with
--     context and, if needed, an observe callback.
function M.spawn_spec(name, command, opts)
  if type(name) ~= "string" or #name == 0 then
    error("provider.spawn_spec: name required, got " .. type(name))
  end
  if type(command) ~= "table" then
    error("provider.spawn_spec: command must be a table, got " .. type(command))
  end
  opts = opts or {}
  local selected_provider = opts.selected_provider
  if type(selected_provider) ~= "function" then
    return nil, require("core.settings").invalid("provider.spawn_spec: opts.selected_provider must be a function")
  end
  local conversations = opts.conversations
  if type(conversations) ~= "table" or type(conversations.context) ~= "function" then
    error("provider.spawn_spec: a conversations context reader is required")
  end

  -- The gate's public tool registry by tool name, kept for the per-policy
  -- text a tool adds to its description (`policy_descriptions`).
  local registered_tools = {}
  local function request_tool_specs(body)
    local specs = tool.request_tool_specs(body.tools, registered_tools,
      json_data.copy(body.tool_specs), body.approval_policy)
    if body.tool_specs == nil and #specs == 0 then return nil end
    if type(nefor.json.mark_array) == "function" then nefor.json.mark_array(specs) end
    return specs
  end

  local make_translator = opts.translator
  if type(make_translator) ~= "function" then
    return nil, require("core.settings").invalid("provider.spawn_spec: opts.translator factory is required")
  end
  local tool_gate = opts.tool_gate
  local translator = make_translator(name, { tool_gate = tool_gate })
  -- Provider-owned tools are a `libs.tool` source built by the translator.
  local provider_tools = translator.tool_source
  if provider_tools ~= nil and (type(tool_gate) ~= "string" or tool_gate == "") then
    return nil, require("core.settings").invalid("provider.spawn_spec: opts.tool_gate is required for provider-owned tools")
  end
  local kinds = translator.kinds
  local pending_compactions, settled_compactions = {}, {}
  local pending_requests, cancelled_requests = {}, {}
  -- A model selection this provider has been asked to adopt but has not
  -- acknowledged yet. The binary reports a refusal as an untargeted turn error;
  -- correlating it here is the only place that knows a selection was in flight,
  -- and turns an anonymous system message into a settled selection failure.
  local pending_model_set = nil

  local function emit_synthetic(from, body)
    nefor.engine.send(nefor.json.encode({
      type = "event",
      from = from,
      ts   = nefor.engine.now(),
      body = body,
    }))
  end

  local accounts = provider_accounts.new(name, opts.usage or {},
    function(body) emit_synthetic(name, body) end, translator.deliver)

  local clone_table = json_data.copy

  local function read_watermark(conversation_id, context)
    if type(conversations.watermark) == "function" then
      local watermark = conversations:watermark(conversation_id)
      if type(watermark) == "number" then return watermark end
    end
    return type(context) == "table" and context.watermark or nil
  end

  local project_skills = opts.project_skill_notice
    and require("libs.compositors.project-skill-context").new(conversations, opts.project_skill_notice,
      function(fact) emit_synthetic(name, conversation_protocol.fact_append { fact = fact }) end)

  local function report(body)
    local reported = provider_protocol.event_reported(clone_table(body or {}))
    reported.provider = name
    emit_synthetic(name, reported)
  end

  local response_usage = require("nefor.context_usage")

  local function publish_context_usage(body)
    local pending = pending_requests[body.request_id]
    if not pending then return end
    if body.event ~= "usage" and body.event ~= "completed" and body.event ~= "result" then return end
    if body.event == "usage" and body.latest_response_usage == nil
        and body.billing_components == nil then
      -- Generic usage may arrive before the response outcome is known. Stage
      -- it under this request; failure drops it without publishing occupancy.
      pending.response_usage = response_usage.from_response(body.usage or body)
    end
    local measured = response_usage.measurement(body.latest_response_usage)
    if not measured and (body.event == "completed" or body.event == "result")
        and body.billing_components == nil then
      measured = response_usage.from_response(body.usage
        or (type(body.result) == "table" and (body.result.usage or body.result)) or body)
        or pending.response_usage
    end
    if not measured then return end
    body.latest_response_usage = measured
    body.model = body.model or pending.model
    emit_synthetic(name, provider_protocol.context_usage {
      provider = name,
      request_id = body.request_id, conversation_id = pending.conversation_id,
      model = body.model, latest_response_usage = measured,
    })
  end

  local function fail_request(body, code, message)
    report({
      request_id = body and body.request_id,
      conversation_id = body and body.conversation_id,
      event = "failed",
      error = { code = code, message = message },
      message = message,
    })
  end

  local function begin_request(body)
    if body.provider ~= name then return false end
    if type(body.request_id) ~= "string" or body.request_id == ""
        or type(body.conversation_id) ~= "string" or body.conversation_id == "" then
      fail_request(body, "invalid_provider_invocation", "provider invocation needs request_id and conversation_id")
      return true
    end
    if pending_requests[body.request_id] then
      fail_request(body, "duplicate_provider_invocation", "provider request is already in flight")
      return true
    end

    local context, read_error = conversations:context(body.conversation_id)
    if not context then
      local fold_error = type(read_error) == "table" and read_error.code
      if conversations.observe and fold_error and fold_error ~= "conversation_not_found" then
        fail_request(body, "provider_history_unavailable", "Provider history is unavailable: " .. fold_error)
      else
        fail_request(body, "conversation_not_found", "conversation context is unavailable")
      end
      return true
    end
    local watermark = read_watermark(body.conversation_id, context)
    if type(body.watermark) == "number"
        and (type(watermark) ~= "number" or watermark < body.watermark) then
      fail_request(body, "conversation_watermark_stale", "conversation context has not reached the invocation watermark")
      return true
    end

    -- Every provider request is an agent's and names that agent's approval
    -- policy; nothing is assumed for one that does not.
    if not tool_approval.is_policy(body.approval_policy) then
      fail_request(body, "invalid_provider_invocation",
        "provider invocation names no approval policy (got `" .. tostring(body.approval_policy) .. "`)")
      return true
    end

    local request = {
      request_id = body.request_id,
      conversation_id = body.conversation_id,
      request_additions = clone_table(opts.request_additions),
      model = body.model,
      reasoning_effort = body.reasoning_effort,
      provider_options = clone_table(body.provider_options),
      tools = clone_table(body.tools),
      output_schema = clone_table(body.output_schema),
      -- The one place a request's tool definitions meet the agent's
      -- approval policy: tools with text for that policy get it appended.
      tool_specs = request_tool_specs(body),
      invocation = clone_table(body.invocation),
    }
    local native, failure = translator.complete(request, context)
    if not native then
      fail_request(body, failure.code, failure.message)
      return true
    end

    if body.notice_id ~= nil then
      local notice = context.policy_state and context.policy_state.notices
        and context.policy_state.notices[body.notice_id]
      local text
      for _, message in ipairs(context.messages or {}) do
        if notice and message.id == notice.message_id then
          local chunks = {}
          for _, chunk in ipairs(message.chunks or {}) do
            if chunk.kind == "text" then chunks[#chunks + 1] = chunk.data end
          end
          text = table.concat(chunks)
        end
      end
      local function contains(value)
        if type(value) == "string" then return text and text ~= "" and value:find(text, 1, true) ~= nil end
        if type(value) == "table" then
          for _, item in pairs(value) do if contains(item) then return true end end
        end
        return false
      end
      local submitted = native.conversation_context
      local submitted_messages = submitted and (submitted.compaction and submitted.tail_messages or submitted.messages)
        or native.messages
      if not notice or notice.epoch_id ~= body.epoch_id or not contains(submitted_messages) then
        fail_request(body, "notice_not_in_submitted_context", "Canonical notice is absent from submitted model context")
        return true
      end
    end

    local delivered, err = translator.deliver(native)
    if not delivered then
      fail_request(body, err.code, err.message)
      return true
    end
    pending_requests[body.request_id] = {
      conversation_id = body.conversation_id,
      model = body.model,
      charged = {},
    }
    if body.notice_id ~= nil then
      emit_synthetic(name, provider_protocol.context_included { provider = name,
        request_id = body.request_id, conversation_id = body.conversation_id, model = body.model,
        context_watermark = context.watermark, history_id = clone_table(context.history_id),
        notice_id = body.notice_id, epoch_id = body.epoch_id })
    end
    return true
  end

  -- A write to a process that is gone needs no line of its own: its exit is
  -- reported once and settles everything pending.
  local function log_refusal(kind, err, request_id)
    if err.code == "unavailable" or err.code == "writer_closed" then return end
    nefor.log.error("provider: write refused", { provider = name, kind = kind,
      request_id = request_id, code = err.code, error = err.message })
  end

  local function cancel_request(body)
    if body.provider ~= nil and body.provider ~= name then return false end
    local request_id = body.request_id
    local pending = type(request_id) == "string" and pending_requests[request_id] or nil
    if not pending then return body.provider == name end
    pending_requests[request_id] = nil
    pending.cancelled = true
    cancelled_requests[request_id] = pending
    -- The manager has already cancelled the invocation. Late usage still counts.
    local native = translator.cancel_completion(request_id)
    local ok, err = translator.deliver(native)
    if not ok then log_refusal(native.kind, err, request_id) end
    return true
  end

  local provider_handler = require("nefor.message_type").receiver {
    [provider_protocol.generate] = begin_request,
    [provider_protocol.cancel] = cancel_request,
  }

  local function adapter_capability(provider, model, options)
    local capability, err = translator.compaction_capability(provider, model, options)
    if err then return nil, err end
    if type(capability) ~= "table" or (capability.kind ~= "supported"
        and capability.kind ~= "unsupported" and capability.kind ~= "unknown") then
      return nil, { code = "compaction_capability_invalid", message = "Adapter returned an invalid capability" }
    end
    return capability
  end
  local function settle_compaction(id)
    pending_compactions[id] = nil
    settled_compactions[id] = true
  end

  local function publish_compaction_failed(request, failure)
    settle_compaction(request.request_id)
    local normalized = error_value.normalize(failure, "provider_compaction_failed", "context compaction failed")
    if type(failure) == "table" then normalized.outcome = failure.outcome end
    emit_synthetic(name, conversation_protocol.context_compact_failed {
      request_id = request.request_id, conversation_id = request.conversation_id,
      epoch_id = request.epoch_id, history_id = clone_table(request.history_id),
      provider = request.provider, model = request.model,
      error = normalized,
    })
  end

  local function cancel_compaction(request, failure)
    local id = request.request_id
    if failure then publish_compaction_failed(request, failure)
    else settle_compaction(id) end
    local native = translator.cancel_compaction(id)
    local ok, err = translator.deliver(native)
    if not ok then log_refusal(native.kind, err, id) end
  end

  local function begin_compaction(delta)
    local binding = delta.change.compaction
    if type(binding) ~= "table" or binding.provider ~= name
        or type(binding.request_id) ~= "string" or type(delta.sequence) ~= "number" then return end
    local request_id = binding.request_id
    if settled_compactions[request_id] or pending_compactions[request_id] then return end

    -- Read the preserved acceptance prefix, not the current head; the head
    -- may already include sibling tool results or a newer checkpoint.
    local input, lookup_error = conversations:accepted_compaction(
      delta.conversation_id, request_id, delta.sequence)
    if input == nil and lookup_error == nil then return end
    if input == nil then
      publish_compaction_failed({ request_id = request_id, conversation_id = delta.conversation_id,
        epoch_id = binding.epoch_id, history_id = binding.history_id, provider = binding.provider,
        model = binding.model }, lookup_error)
      return
    end
    input = clone_table(input)
    local request = input.request
    if request.provider ~= name then return end
    local capability, capability_error = adapter_capability(request.provider, request.model, request.provider_options)
    if not capability then
      publish_compaction_failed(request, capability_error)
      return true
    end
    if capability.kind ~= "supported" then
      publish_compaction_failed(request, { code = capability.kind == "unsupported" and "compaction_unsupported" or "compaction_capability_unknown", message = capability.reason })
      return true
    end
    local native, failure = translator.compact_context(input)
    if not native then return publish_compaction_failed(request, failure) end
    pending_compactions[request_id] = request
    local ok, err = translator.deliver(native)
    if not ok then publish_compaction_failed(request, err) end
  end

  local function finish_compaction(body)
    local request = pending_compactions[body.request_id]
    if not request then return end
    local outcome, err = translator.compaction_outcome(clone_table(body), request)
    if err then return publish_compaction_failed(request, err) end
    if type(outcome) ~= "table" or outcome.request_id ~= request.request_id
        or outcome.conversation_id ~= request.conversation_id then
      return publish_compaction_failed(request, { code = "compaction_outcome_invalid", message = "Adapter outcome correlation mismatch" })
    end
    if outcome.kind ~= "completed" then
      return publish_compaction_failed(request, outcome.error)
    end
    local checkpoint, compatibility = outcome.checkpoint, outcome.compatibility
    local compatible = type(compatibility) == "table" and type(checkpoint) == "table"
        and compatibility.provider == request.provider and compatibility.model == request.model
        and checkpoint.provider == request.provider and checkpoint.model == request.model
        and type(checkpoint.format) == "string" and checkpoint.format ~= ""
        and compatibility.format == checkpoint.format
        and translator.checkpoint_compatible(checkpoint, request.provider,
          request.model, request.provider_options)
    if not compatible then
      return publish_compaction_failed(request, { code = "compaction_checkpoint_invalid", message = "Adapter checkpoint is incompatible" })
    end
    settle_compaction(body.request_id)
    outcome.epoch_id = request.epoch_id
    outcome.history_id = clone_table(request.history_id)
    outcome.provider, outcome.model = request.provider, request.model
    emit_synthetic(name, conversation_protocol.context_compact_complete(outcome))
  end

  -- A notice under the compaction's own id: it lasts until the next attempt,
  -- and whoever shows it can drop it once the compaction settles.
  local function report_compaction_retry(body)
    if not pending_compactions[body.request_id] then return end
    emit_synthetic(name, chat_protocol.toast {
      id = body.request_id, level = "warning", ttl_ms = body.delay_ms + 1500,
      text = ("Compaction retries in %d s: %s"):format(math.ceil(body.delay_ms / 1000), body.message),
    })
  end

  local catalog, catalog_known, preparation_waiters = {}, false, {}
  local preparation_serial = 0
  local function prepare_compaction(input)
    if input.provider ~= name then
      return { kind = "Error", error = { code = "compaction_provider_mismatch", message = "Provider does not match adapter" } }
    end
    local capability, failure = adapter_capability(name, input.model, input.provider_options)
    if not capability then return { kind = "Error", error = failure } end
    local enabled = input.policy ~= nil and input.policy ~= nefor.json.null
      and not (type(input.policy) == "table" and input.policy.kind == "Disabled")
    if enabled and capability.kind ~= "supported" then
      return { kind = "Error", error = { code = capability.kind == "unsupported" and "compaction_unsupported" or "compaction_capability_unknown", message = capability.reason } }
    end
    local window = catalog[input.model]
    if not enabled or window ~= nil then
      return { kind = "Ready", regular_window = window, capability = capability }
    end
    if catalog_known then
      return { kind = "Error", error = { code = "compaction_capacity_missing",
        message = "Regular context window is unavailable for selected model" } }
    end
    local key = input.request_id or input.model
    if not preparation_waiters[key] then
      if not next(preparation_waiters) then
        local ok, err = translator.deliver({ kind = kinds.models_list_requested })
        if not ok then return { kind = "Error", error = err } end
      end
      preparation_serial = preparation_serial + 1
      preparation_waiters[key] = { request_id = input.request_id or (name .. ":compaction-prepare:" .. preparation_serial),
        input = clone_table(input) }
    end
    return { kind = "Waiting", request_id = preparation_waiters[key].request_id }
  end

  local function fail_preparation(failure)
    local waiting = preparation_waiters
    preparation_waiters = {}
    for _, waiter in pairs(waiting) do
      emit_synthetic(name, conversation_protocol.compaction_prepared { provider = name,
        request_id = waiter.request_id, outcome = { kind = "Error",
          error = error_value.normalize(failure, "compaction_catalog_failed", "Catalog preparation failed") } })
    end
  end

  local function observe_catalog(body)
    catalog, catalog_known = {}, true
    for model, window in pairs(body.context_windows or {}) do
      if type(window) == "number" and window > 0 and window < math.huge then catalog[model] = window end
    end
    local waiting = preparation_waiters
    preparation_waiters = {}
    for _, waiter in pairs(waiting) do
      emit_synthetic(name, conversation_protocol.compaction_prepared { provider = name,
        request_id = waiter.request_id, outcome = prepare_compaction(waiter.input) })
    end
  end

  -- from_plugin (binary → bus) — provider lifecycle/usage handling followed
  -- by translator-owned public event projection.
  local function from_plugin(envs)
    for _, env in ipairs(envs) do
      -- Static-token injection runs even when outbound drops the body
      -- (ready/goodbye both return nil from outbound).
      local _, err = translator.maybe_inject_static_token(env, opts)
      if err then log_refusal(kinds.auth_set, err) end

      if type(env.body) == "table" then
        local body = env.body
        if body.kind == kinds.models_listed then observe_catalog(body) end
        if body.kind == kinds.turn_error and body.chat_id == nil and pending_model_set == nil then
          fail_preparation(body.error or body.message)
        end
        if kinds.compaction_retry and body.kind == kinds.compaction_retry then
          report_compaction_retry(body)
          goto continue
        end
        if body.kind == kinds.compaction_result then
          finish_compaction(body)
          goto continue
        end
      end

      local account_message = type(env.body) == "table" and accounts.from_process[env.body.kind]
      if account_message then account_message(env.body); goto continue end

      if type(env.body) == "table" and env.body.kind == kinds.model_set_ack
          and (pending_model_set == nil or env.body.model ~= pending_model_set.model) then goto continue end

      if type(env.body) == "table"
          and env.body.kind == kinds.model_set_ack
          and pending_model_set ~= nil
          and env.body.model == pending_model_set.model then
        -- A superseded model.set may acknowledge after a newer request. Only
        -- the matching ack settles the request this compositor still owns;
        -- otherwise a later rejection would lose its correlation and surface
        -- as an unrelated provider error.
        pending_model_set = nil
      elseif type(env.body) == "table"
          and env.body.kind == kinds.turn_error
          and type(env.body.chat_id) ~= "string"
          and pending_model_set ~= nil then
        local refused = pending_model_set
        pending_model_set = nil
        emit_synthetic(name, session_protocol.model_selection_failed {
          provider = name,
          model = refused.model,
          error = tostring(env.body.message or env.body.error or "provider error"),
        })
        goto continue
      end

      if type(env.body) == "table"
          and env.body.kind == kinds.turn_error
          and type(env.body.chat_id) == "string" then
        env.body.kind = kinds.chat_error
        env.body.message = env.body.message or env.body.error or "provider error"
      end

      if type(env.body) == "table"
          and env.body.kind == provider_protocol.event_reported.kind then goto continue end
      local translated = translator.outbound(env)
      -- Hello is process liveness, not a model-selection event. Preserve the
      -- provider-owned announcement even when the translator cannot derive a
      -- public acknowledgement from it (for example ChatGPT's model-less
      -- hello while its catalog is fetched asynchronously).
      if type(env.body) == "table" and env.body.kind == kinds.hello then
        translator.publish(env.from or name, clone_table(env.body))
      end
      if type(translated) == "table" and translated.kind == kinds.completion_event then
        local request_id = translated.request_id
        if type(request_id) == "string"
            and (pending_requests[request_id] or cancelled_requests[request_id]) then
          translated.kind = nil
          publish_context_usage(translated)
          local pending = pending_requests[request_id]
          local request = pending or cancelled_requests[request_id]
          if translated.event == "usage" and translated.usage then accounts.charge(request, translated) end
          if pending and (translated.event == "completed" or translated.event == "result") then
            accounts.require_charge(request)
          end
          if pending then
            report(translated)
            if (translated.event == "retry" or translated.event == "retry_decision")
                and type(translated.failure_message) == "string" then
              nefor.log.warn("provider: failed attempt", {
                provider = name,
                request_id = request_id,
                attempt = translated.attempt,
                status = translated.status,
                failure_kind = translated.failure_kind or translated.category,
                error = translated.failure_message,
              })
            end
          end
          if translated.event == "completed" or translated.event == "result"
              or translated.event == "failed" or translated.event == "error"
              or translated.event == "interrupted" then
            pending_requests[request_id] = nil
            cancelled_requests[request_id] = nil
          end
        end
        goto continue
      end

      if translated ~= nil then
        translator.publish(env.from or name, translated)
      end
      ::continue::
    end
  end

  local function settle_all_unknown()
    cancelled_requests = {}
    accounts.process_lost()
    fail_preparation({ code = "compaction_catalog_failed", message = "Provider transport lost during catalog preparation" })
    for _, request in pairs(pending_compactions) do
      publish_compaction_failed(request, { code = "provider_delivery_failed", outcome = "unknown",
        message = "Provider compaction delivery failed; prior effects are unknown" })
    end
    if pending_model_set then
      local pending = pending_model_set
      pending_model_set = nil
      emit_synthetic(name, session_protocol.model_selection_failed {
        provider = name, model = pending.model, outcome = "unknown",
        error = "Provider model selection delivery failed" })
    end
    local requests = pending_requests
    pending_requests = {}
    for id, pending in pairs(requests) do
      report({ request_id = id, conversation_id = pending.conversation_id, event = "error",
        error = { code = "provider_delivery_failed", outcome = "unknown",
          message = "Provider delivery failed; prior effects are unknown" } })
    end
  end

  -- to_plugin (bus → binary) — per-envelope:
  --   1. translator.inbound: kind rename, drop UI-shaped prompts,
  --      target-filter provider-scoped envelopes.
  --   2. translator.deliver to the peer's stdin.
  local function to_plugin(envs)
    for _, env in ipairs(envs) do
      -- The gate's public registry: kept for the per-policy tool descriptions.
      if type(env.body) == "table" and env.body.kind == tool_protocol.registered.kind
          and type(env.body.tools) == "table" then
        registered_tools = {}
        for _, spec in ipairs(env.body.tools) do
          if type(spec) == "table" and type(spec.name) == "string" then
            registered_tools[spec.name] = spec
          end
        end
      end
      local kind = type(env.body) == "table" and env.body.kind or nil
      local body = env.body
      if kind == tool_protocol.action_scope_entered.kind and project_skills then
        if body.invocation.provider == name then project_skills(body.invocation.conversation_id, body.root) end
        goto continue
      end
      if kind == conversation_protocol.compaction_prepare_request.kind and body.provider == name then
        local outcome = prepare_compaction(body)
        if outcome.kind ~= "Waiting" then
          emit_synthetic(name, conversation_protocol.compaction_prepared { provider = name,
            request_id = body.request_id, outcome = outcome })
        end
        goto continue
      end
      if provider_tools ~= nil and type(env.body) == "table"
          and env.body.kind == tool_gate .. ".hello" then
        provider_tools.advertise(tool_gate)
      end
      if type(body) == "table" and body.kind == account_usage.query.kind then
        accounts.answer(body)
        goto continue
      end
      if kind == conversation_protocol.context_compact_cancelled.kind
          or kind == conversation_protocol.context_compact_cancel.kind
          or (kind == conversation_protocol.projection_delta.kind and type(body.change) == "table"
            and body.change.kind == "context_compaction_failed") then
        local request_id = kind == conversation_protocol.projection_delta.kind and body.change.request_id or body.request_id
        local request = pending_compactions[request_id]
        if request and request.conversation_id == body.conversation_id then
          local failure = kind == conversation_protocol.context_compact_cancel.kind and {
            code = "compaction_interrupted", message = body.reason or "Compaction interrupted" }
          cancel_compaction(request, failure)
        end
        goto continue
      end
      local handle_provider = type(env.body) == "table" and provider_handler(env.body.kind)
      if handle_provider then
        handle_provider(env.body)
        goto continue
      end
      if kind == session_protocol.reasoning_selected.kind and body.provider == nil
          and selected_provider() == name then
        env = clone_table(env)
        env.body = clone_table(body)
        env.body.provider = name
      end

      if type(env.body) == "table"
          and env.body.kind == conversation_protocol.projection_delta.kind
          and type(env.body.change) == "table"
          and env.body.change.kind == "context_compaction_pending" then
        begin_compaction(env.body)
        goto continue
      end

      local inbound_body = translator.inbound(env)
      if inbound_body ~= nil then
        local ok, err = translator.deliver(inbound_body)
        if inbound_body.kind == kinds.model_set then
          if ok then
            pending_model_set = { model = inbound_body.model }
          else
            emit_synthetic(name, session_protocol.model_selection_failed {
              provider = name, model = inbound_body.model, error = err.message })
          end
        elseif not ok and provider_tools and inbound_body.kind == kinds.web_request then
          provider_tools.result(inbound_body.id, { error = err.message })
        elseif not ok then
          log_refusal(inbound_body.kind, err, inbound_body.request_id or inbound_body.id)
        end
      end
      ::continue::
    end
  end

  local function fold_provider_prefix(entry)
    if conversations.observe then conversations.observe(entry) end
    -- Saved rows come before anyone can ask for a reading, so nothing is
    -- published for each of them.
    if entry.historical and opts.usage then
      local saved = event.decode(entry)
      if saved and saved.decoded.from == name then accounts.restore(saved.body) end
    end
  end

  return {
    name        = name,
    command     = command,
    source      = provider_tools,
    from_plugin = from_plugin,
    to_plugin   = to_plugin,
    fold_before_egress = fold_provider_prefix,
    on_process_observation = function(observation)
      if observation.peer == name then settle_all_unknown() end
    end,
    _internals = {
      pending_requests = function() return pending_requests end,
      accounts = accounts,
    },
  }
end

-- The actor for a provider process that speaks JSON lines
-- (`libs.json-lines-plugin`): it reads `{ from, body }` lines and writes one
-- message body per line. The actor reads the bus for the process: each
-- broadcast row, saved ones included, first updates the provider's state,
-- then each live row goes through `spec.to_plugin`, which decides what reaches
-- the process. Each line the process writes goes through `spec.from_plugin`,
-- which decides what is published. The process announces itself on the bus
-- with its own hello, so its ready line needs nothing more.
--
-- `passes(env)`, when given, says whether a live row may reach this process
-- at all; the config uses it for rows that belong to one exchange between
-- other actors. Pending-result markers and recorded instruction memory never
-- do: they are for the actors that own them.
local owner_only = {
  [require("nefor.action_protocol").pending_result_kind] = true,
  [tool_protocol.pending_result_kind] = true,
  [tool_protocol.instruction_memory_recorded.kind] = true,
}

function M.json_lines(spec, passes)
  local name = spec.name
  local plugin = json_lines_plugin.new {
    name = name, command = spec.command,
    on_ready = function() end,
    on_line = function(body) spec.from_plugin({ { type = "event", from = name, body = body } }) end,
    receive_msg = function(entry)
      if replay.broadcast_step(entry) then spec.fold_before_egress(entry) end
      if entry.historical or entry.origin ~= "step"
          or (entry.target ~= nil and entry.target ~= name) then return end
      local ev = event.decode(entry)
      if not ev or ev.decoded.type ~= "event" then return end
      local from = type(ev.decoded.from) == "string" and ev.decoded.from or "engine"
      local env = { type = "event", from = from, body = ev.body }
      if owner_only[ev.kind] or (passes and not passes(env)) then return end
      spec.to_plugin({ env })
    end,
  }
  plugin.read_imported = true
  plugin.source = spec.source
  plugin.on_process_observation = spec.on_process_observation
  return plugin
end

return M
