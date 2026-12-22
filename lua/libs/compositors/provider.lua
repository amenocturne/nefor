-- A model provider as an actor: one process that answers requests, and the
-- translation between its messages and the shared ones on the bus.
--
--   bus ──► to_plugin ──► translator.inbound ──► process
--   bus ◄── from_plugin ◄── translator.outbound ◄── process
--
-- A request names a conversation instead of carrying its messages. The actor
-- keeps its own copy of each conversation, folded from the same rows everyone
-- reads, and builds the model's context from it. The process remembers nothing
-- between requests.
--
-- So this is where the open work is remembered, by request ID, until the
-- process answers it or is gone: model requests, compactions, nodes waiting
-- for the model list, and the model selection being applied. What the
-- provider's accounts have used lasts for the session and has its own library,
-- `provider-accounts`.

local account_usage = require("nefor.account_usage_protocol")
local chat_protocol = require("nefor.chat_protocol")
local conversation_protocol = require("nefor.conversation_protocol")
local provider_protocol = require("nefor.provider_protocol")
local session_protocol = require("nefor.session_protocol")
local tool_protocol = require("nefor.tool_protocol")
local context_usage = require("nefor.context_usage")
local error_value = require("nefor.error")
local emit_as = require("core.envelope").emit_as
local event = require("core.event")
local json_decode = require("core.json_decode")
local invalid_setting = require("core.settings").invalid
local json_lines_plugin = require("libs.json-lines-plugin")
local provider_accounts = require("libs.compositors.provider-accounts")
local replay = require("libs.sessions.replay")
local tool = require("libs.tool")

local M = {}

-- Whether the translated request really carries the notice its sender says it
-- does. The notice counts as read only then.
local function carries_notice(native, context, body)
  local notice = context.policy_state.notices[body.notice_id]
  if not notice or notice.epoch_id ~= body.epoch_id then return false end
  local text
  for _, message in ipairs(context.messages) do
    if message.id == notice.message_id then text = message.content end
  end
  local compacted = native.conversation_context
  for _, message in ipairs(compacted and compacted.tail_messages or native.messages) do
    if text and message.content == text then return true end
  end
  return false
end

-- How much of the context window the finished response took, added to the
-- event for whoever records it. Plain token counts can arrive before it is
-- known whether the response will complete, so they wait on the request.
local function measure_context(request, body)
  local completed = body.event == "completed"
  if body.event ~= "usage" and not completed then return end
  local measured = context_usage.measurement(body.latest_response_usage)
  -- Billing components add up several responses, so they say nothing about one.
  if not measured and not body.billing_components then
    local result = body.result or body
    local counted = context_usage.from_response(body.usage or result.usage or result)
    if completed then measured = counted or request.counted else request.counted = counted end
  end
  if measured then
    body.latest_response_usage = measured
    body.model = body.model or request.model
  end
end

local FINAL_EVENTS = { completed = true, failed = true, error = true }

-- Model requests, from the invocation to the process's last event about it.
local function model_requests(provider)
  local name, translator = provider.name, provider.translator
  -- By request ID: `conversation_id` and `model`; `charged`, the accounts it
  -- has a charge on; `counted`, its token counts until it completes; and
  -- `cancelled`. A cancelled request stays, because its charge can still
  -- arrive. openai-provider doesn't say when it is done with one, so those stay
  -- for the session.
  local open = {}
  -- The gate's tools by name: some add text to their description for the
  -- approval policy of the agent that asks.
  local registered_tools = {}
  local requests = { open = open }

  local function report(body)
    local reported = provider_protocol.event_reported(body)
    reported.provider = name
    provider.publish(reported)
  end

  function requests.start(body)
    if body.provider ~= name then return end
    local function fail(failure)
      report { request_id = body.request_id, conversation_id = body.conversation_id,
        event = "failed", error = failure, message = failure.message }
    end

    local context, unavailable = provider.conversations:context(body.conversation_id)
    if not context then
      local reason = unavailable and unavailable.code or "conversation_not_found"
      return fail { code = "provider_history_unavailable", message = "Provider history is unavailable: " .. reason }
    end
    local tool_specs, no_policy = tool.request_tool_specs(body.tools, registered_tools,
      body.tool_specs, body.approval_policy)
    if not tool_specs then return fail { code = "invalid_provider_invocation", message = no_policy } end

    local native, failure = translator.complete({
      request_id = body.request_id,
      conversation_id = body.conversation_id,
      model = body.model,
      reasoning_effort = body.reasoning_effort,
      provider_options = body.provider_options,
      request_additions = provider.request_additions,
      tools = body.tools,
      tool_specs = (body.tool_specs or #tool_specs > 0) and nefor.json.mark_array(tool_specs) or nil,
      output_schema = body.output_schema,
    }, context)
    if not native then return fail(failure) end
    if body.notice_id and not carries_notice(native, context, body) then
      return fail { code = "notice_not_in_submitted_context",
        message = "Canonical notice is absent from submitted model context" }
    end
    local delivered, refused = translator.deliver(native)
    if not delivered then return fail(refused) end

    open[body.request_id] = { conversation_id = body.conversation_id, model = body.model, charged = {} }
    if body.notice_id then
      provider.publish(provider_protocol.context_included { provider = name, model = body.model,
        request_id = body.request_id, conversation_id = body.conversation_id,
        context_watermark = context.watermark, history_id = context.history_id,
        notice_id = body.notice_id, epoch_id = body.epoch_id })
    end
  end

  -- Whoever cancelled has already closed the request on its side.
  function requests.cancel(body)
    local request = open[body.request_id]
    if not request then return end
    request.cancelled = true
    provider.send(translator.cancel_completion(body.request_id))
  end

  -- An event of the process about one request.
  function requests.progress(body)
    local request = open[body.request_id]
    if not request then return end
    if FINAL_EVENTS[body.event] then open[body.request_id] = nil end
    if body.event == "usage" and body.usage then provider.accounts.charge(request, body) end
    if request.cancelled then return end

    measure_context(request, body)
    if body.event == "completed" then provider.accounts.require_charge(request, body.request_id) end
    report(body)
    if body.failure_message then
      nefor.log.warn("provider: failed attempt", { provider = name, request_id = body.request_id,
        attempt = body.attempt, status = body.status,
        failure_kind = body.failure_kind or body.category, error = body.failure_message })
    end
  end

  function requests.process_lost()
    for id, request in pairs(open) do
      open[id] = nil
      if not request.cancelled then
        report { request_id = id, conversation_id = request.conversation_id, event = "error",
          error = { code = "provider_delivery_failed", outcome = "unknown",
            message = "Provider delivery failed; prior effects are unknown" } }
      end
    end
  end

  function requests.remember_tools(tools)
    registered_tools = {}
    for _, spec in ipairs(tools) do registered_tools[spec.name] = spec end
  end

  return requests
end

-- Compactions, and what a node must know before it can ask for one.
local function compactions(provider)
  local name, translator, publish = provider.name, provider.translator, provider.publish
  local running = {} -- the compaction request by its ID
  local context_windows -- by model, from the model list; nil until it arrives
  local waiting = {} -- prepare requests that wait for the model list
  local compaction = {}

  local function unsupported()
    local capability = translator.compaction_capability()
    if capability.kind ~= "supported" then
      return { code = "compaction_unsupported", message = capability.reason }
    end
  end

  local function prepared(request, outcome)
    publish(conversation_protocol.compaction_prepared { provider = name,
      request_id = request.request_id, outcome = outcome })
  end

  local function answer_waiting(answer)
    local requests = waiting
    waiting = {}
    for _, request in ipairs(requests) do answer(request) end
  end

  function compaction.list_failed(failure)
    answer_waiting(function(request)
      prepared(request, { kind = "Error",
        error = error_value.normalize(failure, "model_list_failed", "The provider could not list its models") })
    end)
  end

  local function wait_for_list(request)
    waiting[#waiting + 1] = request
    if #waiting > 1 then return end
    local ok, refused = translator.deliver { kind = translator.kinds.models_list_requested }
    if not ok then compaction.list_failed(refused) end
  end

  -- What a node needs for its compaction policy before it calls the model:
  -- whether this provider can compact, and the size of the model's window.
  function compaction.prepare(request)
    local policy, failure = request.policy, nil
    local window = context_windows and context_windows[request.model]
    if policy and policy.kind ~= "Disabled" then
      failure = unsupported()
      if not failure and not context_windows then return wait_for_list(request) end
      if not failure and not window then
        failure = { code = "compaction_capacity_missing",
          message = "Regular context window is unavailable for selected model" }
      end
    end
    prepared(request, failure and { kind = "Error", error = failure }
      or { kind = "Ready", regular_window = window, capability = translator.compaction_capability() })
  end

  function compaction.listed(body)
    context_windows = body.context_windows or {}
    answer_waiting(compaction.prepare)
  end

  local function settle(message, request, fields)
    running[request.request_id] = nil
    for _, key in ipairs({ "request_id", "conversation_id", "epoch_id", "history_id", "provider", "model" }) do
      fields[key] = request[key]
    end
    publish(message(fields))
  end

  local function fail(request, failure)
    local failed = error_value.normalize(failure, "provider_compaction_failed", "context compaction failed")
    failed.outcome = type(failure) == "table" and failure.outcome or nil
    settle(conversation_protocol.context_compact_failed, request, { error = failed })
  end

  local function start(request, sequence)
    local failure = unsupported()
    if failure then return fail(request, failure) end
    -- The conversation as it was when it accepted the compaction. By now it
    -- can hold a sibling's tool result or a newer checkpoint.
    local input, unreadable = provider.conversations:accepted_compaction(
      request.conversation_id, request.request_id, sequence)
    if not input then return fail(request, unreadable) end
    local native, untranslatable = translator.compact_context(input)
    if not native then return fail(request, untranslatable) end
    local ok, refused = translator.deliver(native)
    if not ok then return fail(request, refused) end
    running[request.request_id] = request
  end

  -- The conversation accepted a compaction, or gave one up: the person
  -- cancelled it, or its result was refused.
  function compaction.conversation_changed(delta)
    local change = delta.change
    if change.kind == "context_compaction_pending" and change.compaction.provider == name then
      start(change.compaction, delta.sequence)
    elseif change.kind == "context_compaction_failed" and running[change.request_id] then
      running[change.request_id] = nil
      provider.send(translator.cancel_compaction(change.request_id))
    end
  end

  function compaction.finished(body)
    local request = running[body.request_id]
    if not request then return end
    local checkpoint, failure = translator.compaction_checkpoint(body, request)
    if not checkpoint then return fail(request, failure) end
    settle(conversation_protocol.context_compact_complete, request, { checkpoint = checkpoint,
      compatibility = { provider = checkpoint.provider, model = checkpoint.model, format = checkpoint.format } })
  end

  -- The notice has the compaction's own ID: it lasts until the next attempt,
  -- and whoever shows it can drop it once the compaction settles.
  function compaction.retried(body)
    if not running[body.request_id] then return end
    publish(chat_protocol.toast { id = body.request_id, level = "warning", ttl_ms = body.delay_ms + 1500,
      text = ("Compaction retries in %d s: %s"):format(math.ceil(body.delay_ms / 1000), body.message) })
  end

  function compaction.process_lost()
    compaction.list_failed { code = "model_list_failed",
      message = "The provider stopped before it listed its models" }
    for _, request in pairs(running) do
      fail(request, { code = "provider_delivery_failed", outcome = "unknown",
        message = "Provider compaction delivery failed; prior effects are unknown" })
    end
  end

  return compaction
end

-- `command` starts the process. `opts`:
--
--   translator            (name, { tool_gate }) -> the provider's translator, which
--                         turns shared messages into the process's own and back.
--   conversations         this provider's own copy of the conversations,
--                         `libs.provider-history`.
--   selected_provider     () -> the provider an effort change is for when it
--                         names none.
--   tool_gate             the gate's name; required when the translator brings tools.
--   static_token          a credential the process gets once it is up.
--   request_additions     fields added to every request to the upstream.
--   project_skill_notice  (root) -> text for an agent that starts working in `root`.
--   usage                 the accounts, as `provider-accounts` describes them.
function M.spawn_spec(name, command, opts)
  assert(type(name) == "string" and name ~= "", "provider.spawn_spec: name required")
  assert(type(command) == "table", "provider.spawn_spec: command must be a table")
  assert(opts.conversations, "provider.spawn_spec: conversations required")
  if type(opts.selected_provider) ~= "function" then
    return nil, invalid_setting("provider.spawn_spec: opts.selected_provider must be a function")
  end
  if type(opts.translator) ~= "function" then
    return nil, invalid_setting("provider.spawn_spec: opts.translator factory is required")
  end
  local translator = opts.translator(name, { tool_gate = opts.tool_gate })
  local kinds, provider_tools = translator.kinds, translator.tool_source
  if provider_tools and not opts.tool_gate then
    return nil, invalid_setting("provider.spawn_spec: opts.tool_gate is required for provider-owned tools")
  end

  local function publish(body) emit_as(name, nil, body) end

  -- For a message whose sender expects no answer.
  local function send(native)
    local ok, err = translator.deliver(native)
    -- A write to a process that is gone needs no line of its own: its exit is
    -- reported once and settles everything pending.
    if not ok and err.code ~= "unavailable" and err.code ~= "writer_closed" then
      nefor.log.error("provider: write refused", { provider = name, kind = native.kind,
        request_id = native.request_id or native.id, code = err.code, error = err.message })
    end
  end

  local accounts = provider_accounts.new(name, opts.usage or {}, publish, translator.deliver)
  local provider = { name = name, translator = translator, conversations = opts.conversations,
    request_additions = opts.request_additions, accounts = accounts, publish = publish, send = send }
  local requests, compaction = model_requests(provider), compactions(provider)
  local enter_project = opts.project_skill_notice
    and require("libs.compositors.project-skill-context").new(opts.conversations, opts.project_skill_notice,
      function(fact) publish(conversation_protocol.fact_append { fact = fact }) end)

  -- The model the process was last told to use, until it confirms. It reports a
  -- refusal as an error that names no model, so only this tells what failed.
  local selecting

  local function selection_failed(message, outcome)
    publish(session_protocol.model_selection_failed { provider = name, model = selecting,
      error = message, outcome = outcome })
    selecting = nil
  end

  -- What this actor does with a message from its process, by kind. After a
  -- handler that returns true, and for any other kind, the translator says what
  -- the bus should hear of it, which can be nothing.
  local from_process = {}
  local function on(kind, handle)
    if kind then from_process[kind] = handle end
  end
  for kind, handle in pairs(accounts.from_process) do on(kind, handle) end
  on(kinds.completion_event, requests.progress)
  on(kinds.compaction_result, compaction.finished)
  on(kinds.compaction_retry, compaction.retried)
  on(kinds.models_listed, function(body)
    compaction.listed(body)
    return true
  end)
  on(kinds.models_list_failed, function(body)
    nefor.log.warn("provider: the model list failed", { provider = name, error = body.message })
    compaction.list_failed(body.message)
    return true
  end)
  on(kinds.ready, function()
    if opts.static_token then send { kind = kinds.auth_set, token = opts.static_token } end
  end)
  on(kinds.hello, function(body)
    -- Startup waits for the hello itself. The translator adds the model the
    -- process started with.
    publish(body)
    return true
  end)
  on(kinds.model_set_ack, function(body)
    -- A confirmation of an earlier choice says nothing about the latest.
    if body.model ~= selecting then return end
    selecting = nil
    return true
  end)
  on(kinds.turn_error, function(body)
    -- With a chat it is about one request, whose own last event reports it.
    if body.chat_id then return end
    if selecting then return selection_failed(body.message) end
    nefor.log.warn("provider: a command was refused", { provider = name, error = body.message })
  end)

  local function from_plugin(envs)
    for _, env in ipairs(envs) do
      local handle = from_process[env.body.kind]
      if not handle or handle(env.body) then
        local public = translator.outbound(env)
        if public then publish(public) end
      end
    end
  end

  local function forward(env)
    local native = translator.inbound(env)
    if not native then return end
    if native.kind == kinds.model_set then
      selecting = native.model
      local ok, err = translator.deliver(native)
      if not ok then selection_failed(err.message) end
    elseif native.kind == kinds.models_list_requested then
      local ok, err = translator.deliver(native)
      if not ok then publish(chat_protocol.models_list_failed { provider = name, message = err.message }) end
    elseif native.kind == kinds.web_request then
      local ok, err = translator.deliver(native)
      if not ok then provider_tools.result(native.id, { error = err.message }) end
    else
      send(native)
    end
  end

  -- What this actor does with a message from the bus, by kind. The translator
  -- sees every message after that, and passes on what its process understands.
  local from_bus = {
    [provider_protocol.generate.kind] = requests.start,
    [provider_protocol.cancel.kind] = requests.cancel,
    [account_usage.query.kind] = accounts.answer,
    [conversation_protocol.projection_delta.kind] = compaction.conversation_changed,
    [conversation_protocol.compaction_prepare_request.kind] = function(body)
      if body.provider == name then compaction.prepare(body) end
    end,
    [tool_protocol.registered.kind] = function(body)
      requests.remember_tools(body.tools)
    end,
    [tool_protocol.action_scope_entered.kind] = function(body)
      if enter_project and body.invocation.provider == name then
        enter_project(body.invocation.conversation_id, body.root)
      end
    end,
    [session_protocol.reasoning_selected.kind] = function(body)
      -- A change that names no provider is for the selected one.
      body.provider = body.provider or opts.selected_provider()
    end,
  }
  if provider_tools then
    from_bus[opts.tool_gate .. ".hello"] = function() provider_tools.advertise(opts.tool_gate) end
  end

  local function to_plugin(envs)
    for _, env in ipairs(envs) do
      local handle = from_bus[env.body.kind]
      if handle then handle(env.body) end
      forward(env)
    end
  end

  return {
    name = name,
    command = command,
    source = provider_tools,
    from_plugin = from_plugin,
    to_plugin = to_plugin,
    -- Reads every row before `to_plugin` acts on it, so a request finds its
    -- conversation complete. Saved rows only come this way.
    fold_before_egress = function(entry)
      if opts.conversations.observe then opts.conversations.observe(entry) end
      if entry.historical and opts.usage then
        local saved = json_decode.shared(entry.payload)
        if type(saved) == "table" and saved.from == name and type(saved.body) == "table" then
          accounts.restore(saved.body)
        end
      end
    end,
    -- The process has stopped or its pipe broke. Nothing more will be answered.
    on_process_observation = function(observation)
      if observation.peer ~= name then return end
      accounts.process_lost()
      compaction.process_lost()
      if selecting then selection_failed("Provider model selection delivery failed", "unknown") end
      requests.process_lost()
    end,
    _internals = { open_requests = requests.open, accounts = accounts },
  }
end

-- Rows only the actors that own them read: pending-result markers and recorded
-- instruction memory.
local owner_only = {
  [require("nefor.action_protocol").pending_result_kind] = true,
  [tool_protocol.pending_result_kind] = true,
  [tool_protocol.instruction_memory_recorded.kind] = true,
}

-- The actor for a provider process that speaks JSON lines
-- (`libs.json-lines-plugin`): it reads `{ from, body }` lines and writes one
-- message body per line. Its ready line needs no announcement, because the
-- process says hello on the bus itself.
--
-- `passes(env)`, when given, says whether a live row may reach this process at
-- all; the config uses it for rows of an exchange between other actors.
function M.json_lines(spec, passes)
  local name = spec.name
  local plugin = json_lines_plugin.new {
    name = name, command = spec.command,
    on_ready = function() end,
    on_line = function(body) spec.from_plugin { { type = "event", from = name, body = body } } end,
    receive_msg = function(entry)
      if replay.broadcast_step(entry) then spec.fold_before_egress(entry) end
      if entry.historical or entry.origin ~= "step"
          or (entry.target ~= nil and entry.target ~= name) then return end
      local ev = event.decode(entry)
      if not ev or ev.decoded.type ~= "event" then return end
      local env = { type = "event", from = ev.decoded.from or "engine", body = ev.body }
      if owner_only[ev.kind] or (passes and not passes(env)) then return end
      spec.to_plugin { env }
    end,
  }
  plugin.read_imported = true
  plugin.source = spec.source
  plugin.on_process_observation = spec.on_process_observation
  return plugin
end

return M
