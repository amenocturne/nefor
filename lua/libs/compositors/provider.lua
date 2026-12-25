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
-- library, `provider-accounts`.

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
  for _, message in ipairs(context.compaction and context.short_messages or context.messages) do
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
  return checkpoint and { checkpoint = checkpoint, messages = context.short_messages }
end

local ENDINGS = { completed = true, failed = true, error = true, cancelled = true, lost = true }

-- What the model has answered, as one message of the conversation, goes with the end of the
-- answer. The calls come one by one before it.
local function gather_answer(request, body)
  if body.kind == "retry" then request.calls = {} end
  if body.kind == "tool_call" then
    request.calls[#request.calls + 1] = { id = body.id, name = body.name, arguments = body.arguments }
  elseif body.kind == "completed" then
    body.message = { role = "assistant", content = body.text or "", tool_calls = nefor.json.mark_array(request.calls),
      provider_context = body.provider_context }
  end
end

-- When the model can't do what the request asks for, the message also says what to choose
-- instead. Then comes what the service said.
local function explain_refusal(request, body)
  local advice
  if body.code == "tools_unsupported" then
    advice = ("%s can't use tools, and this agent needs them. Choose another model."):format(request.model)
  elseif body.code == "thinking_unsupported" and request.reasoning_effort == "none" then
    advice = ("%s can't think, and its service takes no effort for it, not even `none`. Choose another model, or take "
      .. "`reasoning_effort` out of config/settings.lua and start a new session."):format(request.model)
  elseif body.code == "thinking_unsupported" then
    advice = ("%s can't think. Choose the effort `none`."):format(request.model)
  elseif body.code == "effort_unsupported" then
    advice = ("%s doesn't have the effort `%s`. Choose another one."):format(request.model, request.reasoning_effort)
  end
  if advice then body.message = advice .. "\n" .. body.message end
end

-- Model requests, from the invocation to the last event about it.
local function model_requests(provider)
  local name = provider.name
  -- By request ID, what is known of each:
  --   id, conversation_id, model, reasoning_effort
  --   running     what the client returned
  --   counted     its token counts, until it completes
  --   calls       the tool calls of the answer so far
  --   streamed    whether this attempt has said something
  --   cancelled   it stays until it has ended, because its charge can still arrive
  local open = {}
  local registered_tools = {} -- the gate's, by name
  local requests = {}

  local function report(request, body)
    local reported = provider_protocol.event(body)
    reported.provider, reported.request_id, reported.event = name, request.id, body.kind
    reported.conversation_id = request.conversation_id
    provider.publish(reported)
  end

  local function progress(request, body)
    if ENDINGS[body.kind] then open[request.id] = nil end
    if body.kind == "usage" and body.usage then provider.accounts.charge(request, body) end
    if request.cancelled then return end

    if body.kind == "lost" then
      local message = "Provider delivery failed; prior effects are unknown"
      body = { kind = "failed", message = message,
        error = { code = "provider_delivery_failed", outcome = "unknown", message = message } }
    end
    measure_context(request, body)
    gather_answer(request, body)
    if body.kind == "failed" then explain_refusal(request, body) end
    report(request, body)
    if body.failure_message then
      nefor.log.warn("provider: failed attempt", { provider = name, request_id = request.id,
        attempt = body.attempt, status = body.status,
        failure_kind = body.failure_kind or body.category, error = body.failure_message })
    end
  end

  function requests.start(body)
    if body.provider ~= name then return end
    local id = body.request_id
    local request = { id = id, conversation_id = body.conversation_id, model = body.model,
      reasoning_effort = body.reasoning_effort, calls = {} }
    local function refuse(code, message)
      report(request, { kind = "failed", error = { code = code, message = message }, message = message })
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

  -- What a node needs for its compaction policy before it calls the model: whether this
  -- provider can compact, the size of the model's window, and for a conversation of an agent
  -- how much of that is `used`.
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
      or { kind = "Ready", regular_window = window, capability = compaction.capability,
        used = request.conversation_id and provider.conversations:used(request.conversation_id) })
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

  -- How whoever asked hears of the end, with a `checkpoint` or an `error`: the lead's
  -- conversation takes it as a fact, and an agent as an event of its request.
  local function tell_the_lead(request, fields)
    for _, key in ipairs({ "request_id", "conversation_id", "epoch_id", "history_id", "provider", "model" }) do
      fields[key] = request[key]
    end
    local message = fields.checkpoint and conversation_protocol.context_compact_complete
      or conversation_protocol.context_compact_failed
    publish(message(fields))
  end

  local function tell_the_agent(request, fields)
    fields.event = fields.checkpoint and "compacted" or "failed"
    fields.provider, fields.request_id, fields.conversation_id = name, request.request_id, request.conversation_id
    publish(provider_protocol.event(fields))
  end

  local function settle(request, tell, fields)
    running[request.request_id] = nil
    tell(request, fields)
  end

  local function fail(request, tell, failure)
    local failed = error_value.normalize(failure, "provider_compaction_failed", "context compaction failed")
    failed.outcome = type(failure) == "table" and failure.outcome or nil
    settle(request, tell, { error = failed })
  end

  local function progress(request, tell, body)
    if body.kind == "retry" then
      -- The notice has the compaction's own ID: it lasts until the next attempt,
      -- and whoever shows it can drop it once the compaction settles.
      publish(chat_protocol.toast { id = request.request_id, level = "warn", ttl_ms = body.delay_ms + 1500,
        text = ("Compaction retries in %d s: %s"):format(math.ceil(body.delay_ms / 1000), body.message) })
    elseif body.kind == "completed" then
      settle(request, tell, { checkpoint = body.checkpoint })
    elseif body.kind == "failed" then
      fail(request, tell, body)
    elseif body.kind == "lost" then
      fail(request, tell, { code = "provider_delivery_failed", outcome = "unknown",
        message = "Provider compaction delivery failed; prior effects are unknown" })
    end
  end

  -- `read()` gives the part of the conversation to compact, or nil and why not. This provider
  -- has read as far as the message that asks for it, so its copy of the conversation is as long
  -- as that of whoever asks.
  local function start(request, tell, read)
    local failure = unsupported()
    if failure then return fail(request, tell, failure) end
    local context, unavailable = read()
    if not context then return fail(request, tell, unavailable) end
    running[request.request_id] = true
    local handle = client:compact({
      model = request.model,
      messages = context.messages,
      shortened = shortened(context),
      conversation = request.conversation_id,
      -- The service takes them for a part of the conversation. Which of them its agent has
      -- is not known here.
      tools = provider.registered_tools,
      options = request.provider_options,
    }, function(answer) progress(request, tell, answer) end)
    if running[request.request_id] then running[request.request_id] = handle end
  end

  -- An agent asks.
  function compaction.compact(request)
    if request.provider ~= name then return end
    start(request, tell_the_agent, function() return provider.conversations:to_compact(request.conversation_id) end)
  end

  function compaction.cancel(request)
    if not running[request.request_id] then return end
    running[request.request_id]:cancel()
    running[request.request_id] = nil
  end

  -- The conversation accepted a compaction, or gave one up: the person
  -- cancelled it, or its result was refused.
  function compaction.fact_recorded(body)
    local fact = body.event
    if body.duplicate then return end
    if fact.kind == "context_compaction_requested" and fact.provider == name then
      start(fact, tell_the_lead, function()
        return provider.conversations:context(fact.conversation_id,
          { provider = name, model = fact.model, history_cutoff = fact.history_cutoff })
      end)
    elseif fact.kind == "context_compaction_failed" then
      compaction.cancel(fact)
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
  side.compaction_capability = compaction.capability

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
    [provider_protocol.cancel.kind] = function(body)
      requests.cancel(body)
      compaction.cancel(body)
    end,
    [provider_protocol.compact.kind] = compaction.compact,
    [account_usage.query.kind] = accounts.answer,
    [conversation_protocol.fact_recorded.kind] = compaction.fact_recorded,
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
        if conversations.observe then conversations.observe(entry) end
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
  return actor
end

return M
