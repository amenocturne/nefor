-- A model provider as an actor of the agent.
--
-- A provider plugin, such as plugins/openai, knows nothing of the agent: given messages,
-- it says how the answer goes. This actor knows the agent, and uses the plugin's client:
--
--   bus ──request──► which conversation, which tools ──► client:stream
--   bus ◄──events── cost, context window ◄────────────── on_event
--
-- A request names a conversation instead of carrying its messages. The actor
-- keeps its own copy of each conversation, folded from the same rows everyone
-- reads, and builds the model's context from it. Nothing behind the client
-- remembers anything between requests.
--
-- This is what the actor uses of a client:
--
--   client:stream(request, on_event)   asks the model; returns what can `:cancel()`
--   client:models(reply)               lists the models: reply(list), or reply(nil, err)
--
-- and these of a client that has them, as plugins/chatgpt describes them:
--
--   client:compact(request, on_event), client:context_window(model)
--   client:sign_in(), client:sign_out()
--   client:limits(reply)
--
-- What the provider's accounts have used lasts for the session and has its own
-- library, `provider-accounts`. The mock has no plugin of this kind yet:
-- `translated-provider` makes a client of it.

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
local provider_accounts = require("libs.compositors.provider-accounts")
local replay = require("libs.sessions.replay")
local tool = require("libs.tool")

local M = {}

-- Whether the model will read the notice that the sender says is in the context. The
-- notice counts as read only then.
local function has_notice(context, body)
  local notice = context.policy_state.notices[body.notice_id]
  if not notice or notice.epoch_id ~= body.epoch_id then return false end
  for _, message in ipairs(context.compaction and context.tail_messages or context.messages) do
    if message.id == notice.message_id then return true end
  end
  return false
end

-- How much of the context window the finished response took, added to the
-- event for whoever records it. Plain token counts can arrive before it is
-- known whether the response will complete, so they wait on the request.
local function measure_context(request, body)
  local completed = body.kind == "completed"
  if body.kind ~= "usage" and not completed then return end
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

-- The definitions of the tools a request names. `own` are those the request brings
-- itself, and those that say more to an agent with its approval policy.
local function named_tools(body, own, registered)
  local own_by_name, tools = {}, {}
  for _, spec in ipairs(own) do own_by_name[spec.name] = spec end
  for _, name in ipairs(body.tools or {}) do
    local spec = own_by_name[name] or registered[name]
    if spec then
      tools[#tools + 1] = spec
    else
      nefor.log.warn("provider: a request names an unknown tool", { request_id = body.request_id, tool = name })
    end
  end
  return tools
end

-- The conversation from its latest checkpoint on, for a model that can read that.
local function shortened(context)
  local checkpoint = context.compaction and context.compaction.checkpoint
  return checkpoint and { checkpoint = checkpoint, messages = context.tail_messages }
end

local ENDINGS = { completed = true, failed = true, error = true, cancelled = true, lost = true }

-- Model requests, from the invocation to the last event about it.
local function model_requests(provider)
  local name = provider.name
  -- By request ID: `id`, `conversation_id` and `model`; `running`, what the client
  -- returned; `charged`, the accounts it has a charge on; `counted`, its token counts
  -- until it completes; `streamed`, whether this attempt has said something; and
  -- `cancelled`. A cancelled request stays until it has ended, because its charge can still
  -- arrive.
  local open = {}
  local registered_tools = {} -- the gate's, by name
  local requests = { open = open }

  local function report(id, body)
    local reported = provider_protocol.event_reported(body)
    reported.provider, reported.request_id, reported.event = name, id, body.kind
    provider.publish(reported)
  end

  local function progress(request, body)
    if ENDINGS[body.kind] then open[request.id] = nil end
    if body.kind == "usage" and body.usage then provider.accounts.charge(request, body) end
    if request.cancelled then return end

    if body.kind == "lost" then
      body = { kind = "error", conversation_id = request.conversation_id,
        error = { code = "provider_delivery_failed", outcome = "unknown",
          message = "Provider delivery failed; prior effects are unknown" } }
    end
    measure_context(request, body)
    if body.kind == "completed" then provider.accounts.require_charge(request) end
    -- TODO: remove when no node of MAG reads the answers of a provider itself. A turn of
    -- the agent knows what a retry means.
    if body.kind == "retry" and request.streamed then
      report(request.id, { kind = "attempt_discarded", attempt = body.attempt })
    end
    request.streamed = body.kind == "text_delta" or body.kind == "reasoning_delta"
      or body.kind ~= "retry" and request.streamed
    report(request.id, body)
    if body.failure_message then
      nefor.log.warn("provider: failed attempt", { provider = name, request_id = request.id,
        attempt = body.attempt, status = body.status,
        failure_kind = body.failure_kind or body.category, error = body.failure_message })
    end
  end

  function requests.start(body)
    if body.provider ~= name then return end
    local id = body.request_id
    local function refuse(code, message)
      report(id, { kind = "failed", conversation_id = body.conversation_id,
        error = { code = code, message = message }, message = message })
    end

    local context, unavailable = provider.conversations:context(body.conversation_id)
    if not context then
      local reason = unavailable and unavailable.code or "conversation_not_found"
      return refuse("provider_history_unavailable", "Provider history is unavailable: " .. reason)
    end
    local own_tools, no_policy = tool.request_tool_specs(body.tools, registered_tools,
      body.tool_specs, body.approval_policy)
    if not own_tools then return refuse("invalid_provider_invocation", no_policy) end
    if body.notice_id and not has_notice(context, body) then
      return refuse("notice_not_in_submitted_context", "Canonical notice is absent from submitted model context")
    end

    local request = { id = id, conversation_id = body.conversation_id, model = body.model, charged = {} }
    open[id] = request
    request.running = provider.client:stream({
      model = body.model,
      messages = context.messages,
      shortened = shortened(context),
      conversation = body.conversation_id,
      tools = named_tools(body, own_tools, registered_tools),
      reasoning_effort = body.reasoning_effort,
      output_schema = body.output_schema,
      options = body.provider_options,
      additions = provider.request_additions,
      -- TODO: remove with `translated-provider`; no plugin reads these.
      invocation = body, context = context, own_tools = own_tools,
    }, function(answer) progress(request, answer) end)
    if body.notice_id and open[id] then
      provider.publish(provider_protocol.context_included { provider = name, model = body.model,
        request_id = id, conversation_id = body.conversation_id,
        context_watermark = context.watermark, history_id = context.history_id,
        notice_id = body.notice_id, epoch_id = body.epoch_id })
    end
  end

  -- Whoever cancelled has already closed the request on its side.
  function requests.cancel(body)
    local request = open[body.request_id]
    if not request then return end
    request.cancelled = true
    request.running:cancel()
  end

  function requests.remember_tools(tools)
    provider.registered_tools, registered_tools = tools, {}
    for _, spec in ipairs(tools) do registered_tools[spec.name] = spec end
  end

  return requests
end

-- Compactions, and what a node must know before it can ask for one.
local function compactions(provider)
  local name, client, publish = provider.name, provider.client, provider.publish
  local running = {} -- by the compaction's ID: what the client returned, or true before that
  local context_windows -- by model, from the model list; nil until it arrives
  local waiting = {} -- prepare requests that wait for the model list
  local compaction = {}

  compaction.capability = client.compact and { kind = "supported" }
    or { kind = "unsupported", reason = "context compaction is not supported by " .. name }

  local function unsupported()
    if not client.compact then
      return { code = "compaction_unsupported", message = compaction.capability.reason }
    end
  end

  local function prepared(request, outcome)
    publish(conversation_protocol.compaction_prepared { provider = name,
      request_id = request.request_id, outcome = outcome })
  end

  -- What a node needs for its compaction policy before it calls the model:
  -- whether this provider can compact, and the size of the model's window.
  function compaction.prepare(request)
    local policy, failure = request.policy, nil
    local window = context_windows and context_windows[request.model]
    if policy and policy.kind ~= "Disabled" then
      failure = unsupported()
      if not failure and not context_windows then
        waiting[#waiting + 1] = request
        if #waiting == 1 then client:models(provider.models_listed) end
        return
      end
      if not failure and not window then
        failure = { code = "compaction_capacity_missing",
          message = "Regular context window is unavailable for selected model" }
      end
    end
    prepared(request, failure and { kind = "Error", error = failure }
      or { kind = "Ready", regular_window = window, capability = compaction.capability })
  end

  function compaction.models_listed(list, failure)
    local requests = waiting
    waiting = {}
    if list then context_windows = list.context_windows or {} end
    for _, request in ipairs(requests) do
      if list then
        compaction.prepare(request)
      else
        prepared(request, { kind = "Error",
          error = error_value.normalize(failure, "model_list_failed", "The provider could not list its models") })
      end
    end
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

  local function progress(request, body)
    if body.kind == "retry" then
      -- The notice has the compaction's own ID: it lasts until the next attempt,
      -- and whoever shows it can drop it once the compaction settles.
      publish(chat_protocol.toast { id = request.request_id, level = "warn", ttl_ms = body.delay_ms + 1500,
        text = ("Compaction retries in %d s: %s"):format(math.ceil(body.delay_ms / 1000), body.message) })
    elseif body.kind == "completed" then
      local checkpoint = body.checkpoint
      settle(conversation_protocol.context_compact_complete, request, { checkpoint = checkpoint,
        compatibility = { provider = checkpoint.provider, model = checkpoint.model, format = checkpoint.format } })
    elseif body.kind == "failed" then
      fail(request, body)
    elseif body.kind == "lost" then
      fail(request, { code = "provider_delivery_failed", outcome = "unknown",
        message = "Provider compaction delivery failed; prior effects are unknown" })
    end
  end

  local function start(request, sequence)
    local failure = unsupported()
    if failure then return fail(request, failure) end
    -- The conversation as it was when it accepted the compaction. By now it
    -- can hold a sibling's tool result or a newer checkpoint.
    local input, unreadable = provider.conversations:accepted_compaction(
      request.conversation_id, request.request_id, sequence)
    if not input then return fail(request, unreadable) end
    running[request.request_id] = true
    local handle = client:compact({
      model = request.model,
      messages = input.context.messages,
      shortened = shortened(input.context),
      conversation = request.conversation_id,
      -- The service takes them for a part of the conversation. Which of them its agent has
      -- is not known here.
      tools = provider.registered_tools,
      options = request.provider_options,
      -- TODO: remove with `translated-provider`; no plugin reads this.
      input = input,
    }, function(answer) progress(request, answer) end)
    if running[request.request_id] then running[request.request_id] = handle end
  end

  -- The conversation accepted a compaction, or gave one up: the person
  -- cancelled it, or its result was refused.
  function compaction.conversation_changed(delta)
    local change = delta.change
    if change.kind == "context_compaction_pending" and change.compaction.provider == name then
      start(change.compaction, delta.sequence)
    elseif change.kind == "context_compaction_failed" and running[change.request_id] then
      running[change.request_id]:cancel()
      running[change.request_id] = nil
    end
  end

  return compaction
end

-- What the agent does with a provider, whatever is behind its client. `opts`:
--
--   conversations         this provider's own copy of the conversations,
--                         `libs.provider-history`.
--   request_additions     fields added to every request to the upstream.
--   project_skill_notice  (root) -> text for an agent that starts working in `root`.
--   usage                 the accounts, as `provider-accounts` describes them.
function M.agent_side(name, client, opts)
  local conversations = assert(opts.conversations, "provider: conversations required")
  local function publish(body) emit_as(name, nil, body) end
  local accounts = provider_accounts.new(name, opts.usage or {}, publish, client)
  local side = { name = name, client = client, conversations = conversations, publish = publish,
    accounts = accounts, request_additions = opts.request_additions, registered_tools = {} }
  local requests, compaction = model_requests(side), compactions(side)
  side.open_requests, side.compaction_capability = requests.open, compaction.capability

  -- Every list is for everybody: for the nodes that wait for it, and the picker of the chat.
  function side.models_listed(list, err)
    if err then
      nefor.log.warn("provider: the model list failed", { provider = name, error = err.message })
      if err.code == "unauthorized" then publish(chat_protocol.auth_status { provider = name, state = "error" }) end
    end
    compaction.models_listed(list, err)
    local listed = list and chat_protocol.models_listed(list)
      or chat_protocol.models_list_failed { message = err.message }
    listed.provider = name
    publish(listed)
  end

  local enter_project = opts.project_skill_notice
    and require("libs.compositors.project-skill-context").new(conversations, opts.project_skill_notice,
      function(fact) publish(conversation_protocol.fact_append { fact = fact }) end)

  local from_bus = {
    [provider_protocol.generate.kind] = requests.start,
    [provider_protocol.cancel.kind] = requests.cancel,
    [account_usage.query.kind] = accounts.answer,
    [conversation_protocol.projection_delta.kind] = compaction.conversation_changed,
    [conversation_protocol.compaction_prepare_request.kind] = function(body)
      if body.provider == name then compaction.prepare(body) end
    end,
    [tool_protocol.registered.kind] = function(body) requests.remember_tools(body.tools) end,
    [tool_protocol.action_scope_entered.kind] = function(body)
      if enter_project and body.invocation.provider == name then
        enter_project(body.invocation.conversation_id, body.root)
      end
    end,
  }

  function side.handle(body)
    local handle = from_bus[body.kind]
    if handle then handle(body) end
  end

  -- The body of a row that is for this actor, and who said it.
  function side.read(entry)
    if conversations.observe and replay.broadcast_step(entry) then conversations.observe(entry) end
    if entry.origin ~= "step" or (entry.target ~= nil and entry.target ~= name) then return end
    local decoded = event.decode(entry)
    if decoded and decoded.decoded.type == "event" then return decoded.body, decoded.decoded.from end
  end

  function side.read_old(rows, file_count)
    for i, entry in ipairs(rows) do
      if replay.broadcast_step(entry) then
        if conversations.observe then conversations.observe(entry, i <= file_count) end
        local env = json_decode.shared(entry.payload)
        if type(env) == "table" and type(env.body) == "table" then
          if opts.usage and env.from == name then accounts.restore(env.body) end
          if i > file_count and env.type == "event" and env.body.kind == tool_protocol.registered.kind then
            requests.remember_tools(env.body.tools)
          end
        end
      end
    end
  end

  return side
end

-- Limits also change by what a person does elsewhere with the same account.
local LIMITS_REFRESH_MS = 5 * 60 * 1000

-- The actor for a provider plugin. `start(hooks)` returns the client; the plugin gets the
-- hooks as options. Whoever starts the actor can set its `on_stderr` and `on_exit`.
-- `opts` are those of `agent_side`, and `model`, the client's own, and `has_key`, for a
-- service one doesn't sign in to.
function M.new(name, start, opts)
  local actor = { name = name, on_stderr = function(_line) end, on_exit = function(_code) end }
  local client, side
  local signed_in -- the state of the account, when there is one to sign in to
  local refreshing = false

  local function publish(body) emit_as(name, nil, body) end
  local function in_use(model, origin)
    publish(session_protocol.model_selection_ack { provider = name, model = model, selection_origin = origin })
  end

  local function refresh_limits()
    refreshing = true
    nefor.process.after(LIMITS_REFRESH_MS, function()
      if signed_in == "connected" then side.accounts.refresh_limits() end
      refresh_limits()
    end)
  end

  local function account_changed(account)
    local before = signed_in
    signed_in = account.state
    publish(chat_protocol.auth_status { provider = name, state = account.state, message = account.message,
      source = account.source, supports_login = true })
    if signed_in ~= "connected" or before == "connected" then return end
    -- When nobody has asked for the models, a failure is no news.
    client:models(function(list, err)
      if list then return side.models_listed(list) end
      nefor.log.warn("provider: the model list failed", { provider = name, error = err.message })
    end)
    side.accounts.refresh_limits()
    if not refreshing then refresh_limits() end
  end

  client = start {
    -- The start of the agent waits for the hello.
    on_ready = function()
      publish { kind = name .. ".hello" }
      if not client.sign_in then
        publish(chat_protocol.auth_status { provider = name, state = opts.has_key and "connected" or "login_required" })
      end
      if opts.model then in_use(opts.model, "provider_boot") end
    end,
    on_account = account_changed,
    on_limits = function(limits) side.accounts.limits_changed(limits) end,
    on_stderr = function(line) actor.on_stderr(line) end,
    on_exit = function(code)
      signed_in = nil
      actor.on_exit(code)
    end,
  }
  side = M.agent_side(name, client, opts)

  -- Every request names its model, so there is nothing the plugin has to accept. But a
  -- conversation can only be shortened in time when the size of the window is known.
  local function select(model)
    if client.context_window and not client:context_window(model) then
      return publish(session_protocol.model_selection_failed { provider = name, model = model,
        error = ("model %q has no known context window and cannot be selected"):format(model) })
    end
    in_use(model)
    -- Picking one of this provider's models is as good as asking to sign in.
    if signed_in == "login_required" or signed_in == "error" then client:sign_in() end
  end

  function actor.receive_msg(entry)
    local body = side.read(entry)
    if not body then return end
    side.handle(body)
    if body.provider ~= name then return end
    if body.kind == chat_protocol.model_list_requested.kind then
      client:models(side.models_listed)
    elseif body.kind == session_protocol.model_selected.kind and (body.model or "") ~= "" then
      select(body.model)
    elseif body.kind == chat_protocol.login_requested.kind and client.sign_in then
      client:sign_in()
    elseif body.kind == chat_protocol.logout_requested.kind and client.sign_out then
      client:sign_out()
    end
  end

  actor.connect = function() return client:connect() end
  actor.read_old = side.read_old
  actor.compaction_capability = side.compaction_capability
  -- The client has told everybody who waits.
  actor.process_lost = function() end
  return actor
end

return M
