-- Provider-boundary translation for openai-compatible processes. Durable
-- conversation reconstruction belongs to conversation-manager.

local json = nefor.json
local chat_protocol = require("nefor.chat_protocol")
local session_protocol = require("nefor.session_protocol")
local json_data = require("nefor.json_copy")

local M = {}
local clone_table = json_data.copy

function M.retry_args(policy)
  assert(type(policy) == "table", "openai-provider.retry_args: policy table required")
  return { "--retry-policy", json.encode(policy) }
end

-- Test-only: drop module-level state.
function M._reset()
end

function M.translator(name)
  assert(type(name) == "string" and #name > 0,
    "openai-provider.translator: name required")

  local prefix = name .. "."

  local kinds = {
    stream_delta            = prefix .. "stream.delta",
    stream_end              = prefix .. "stream.end",
    stream_reasoning_delta  = prefix .. "stream.reasoning_delta",
    stream_reasoning_end    = prefix .. "stream.reasoning_end",
    stream_retry            = prefix .. "stream.retry",
    session_stats           = prefix .. "session.stats",
    auth_status             = prefix .. "auth.status",
    auth_set                = prefix .. "auth.set",
    models_listed           = prefix .. "models.listed",
    models_list_requested   = prefix .. "models.list_requested",
    model_set               = prefix .. "model.set",
    model_set_ack           = prefix .. "model.set_ack",
    reasoning_set           = prefix .. "reasoning.set",
    reasoning_set_ack       = prefix .. "reasoning.set_ack",
    turn_error              = prefix .. "turn.error",
    chat_error              = prefix .. "chat.error",
    chat_complete_result    = prefix .. "chat.complete.result",
    chat_compaction_commit  = prefix .. "chat.compaction.commit",
    chat_compaction_restore = prefix .. "chat.compaction.restore",
    chat_append             = prefix .. "chat.append",
    completion_request      = prefix .. "completion.request",
    completion_cancel       = prefix .. "completion.cancel",
    completion_event        = prefix .. "completion.event",
    hello                   = prefix .. "hello",
    ready                   = prefix .. "ready",
    goodbye                 = prefix .. "goodbye",
    login_requested         = prefix .. "login_requested",
    logout_requested        = prefix .. "logout_requested",
  }

  local injected_static = false

  -- binary -> bus. Returns the (shallow-copied) body with kind possibly
  -- renamed, or nil to drop.
  local function outbound(env)
    if type(env) ~= "table" or env.type ~= "event"
        or type(env.body) ~= "table" then
      return nil
    end

    -- Shallow-copy so callers can mutate without affecting the source.
    local body = {}
    for k, v in pairs(env.body) do body[k] = v end

    local k = body.kind
    if k == kinds.completion_event then
      if type(body.request_id) ~= "string" or body.request_id == "" then return nil end
      return body
    elseif k == kinds.auth_status then
      body.kind = chat_protocol.auth_status.kind
      body.provider = name
      return body
    elseif k == kinds.models_listed then
      body.kind = chat_protocol.models_listed.kind
      body.provider = name
      return body
    elseif k == kinds.model_set_ack then
      body.kind = session_protocol.model_selection_ack.kind
      body.provider = name
      return body
    elseif k == kinds.reasoning_set_ack then
      body.kind = session_protocol.reasoning_selection_ack.kind
      body.provider = name
      return body
    elseif k == kinds.chat_compaction_commit then
      body.kind = chat_protocol.compaction_commit.kind
      body.provider = name
      return body
    elseif k == kinds.hello then
      local model = body.model
      if type(model) == "string" and #model > 0 then
        return session_protocol.model_selection_ack {
          provider = name,
          model    = model,
          selection_origin = "provider_boot",
        }
      end
      return nil
    end
    return nil
  end

  -- bus -> binary. Returns body|nil; nil drops the delivery.
  local function inbound(env)
    if type(env) ~= "table" or env.type ~= "event"
        or type(env.body) ~= "table" then
      return nil
    end

    -- Don't echo back envelopes we ourselves published onto the bus.
    if env.from == name then return nil end

    local body = {}
    for k, v in pairs(env.body) do body[k] = v end

    local k = body.kind
    -- The compositor delivers requests and cancellations privately via
    -- complete and cancel_completion, never by forwarding bus traffic.
    if k == "tool.register" or (kinds.usage_requested and k == kinds.usage_requested) then
      return body
    elseif k == chat_protocol.auth_set.kind then
      if body.provider ~= name then return nil end
      return { kind = kinds.auth_set, token = body.token }
    elseif k == chat_protocol.login_requested.kind then
      if body.provider ~= name then return nil end
      return { kind = kinds.login_requested }
    elseif k == chat_protocol.logout_requested.kind then
      if body.provider ~= name then return nil end
      return { kind = kinds.logout_requested }
    elseif k == chat_protocol.model_list_requested.kind then
      if body.provider ~= name then return nil end
      return { kind = kinds.models_list_requested }
    elseif k == session_protocol.model_selected.kind then
      if body.provider ~= name then return nil end
      return {
        kind  = kinds.model_set,
        model = body.model,
      }
    elseif k == session_protocol.reasoning_selected.kind then
      if body.provider ~= name then return nil end
      return {
        kind   = kinds.reasoning_set,
        effort = body.effort or body.reasoning_effort,
      }
    end
    return nil
  end

  local function publish(from, body)
    nefor.engine.send(json.encode({
      type = "event",
      from = from,
      ts   = nefor.engine.now(),
      body = body,
    }))
  end

  -- The process reads one `{ from, body }` object per line. Everything the
  -- compositor hands it goes out under one sender, `engine`.
  local function deliver(body)
    return nefor.engine.deliver(name, json.encode({ from = "engine", body = body }))
  end

  -- Once, when the binary's <prefix>.ready first arrives and
  -- opts.static_token is set, deliver an auth.set direct to the peer
  -- (don't pollute the bus log; auth.set is a targeted control
  -- envelope). Idempotent — second ready is a no-op.
  -- Returns false when skipped, otherwise the admission result.
  local function maybe_inject_static_token(env, opts)
    if injected_static then return false end
    if type(env) ~= "table" or type(env.body) ~= "table" then return false end
    if env.body.kind ~= kinds.ready then return false end
    if type(opts) ~= "table" then return false end
    local token = opts.static_token
    if token == nil then return false end
    local ok, err = deliver({ kind = kinds.auth_set, token = token })
    injected_static = ok == true
    return ok, err
  end

  local function context_message(message)
    -- Canonical projections also carry transcript chunks, structured values,
    -- and presentation metadata. Only content is model input; forwarding the
    -- other views repeats embedded media on the bounded process wire.
    local out = {}
    for _, field in ipairs({ "role", "content", "tool_call_id", "tool_name", "name",
        "tool_calls", "provider_context" }) do
      out[field] = clone_table(message[field])
    end
    if out.role ~= "assistant"
        or type(out.tool_calls) ~= "table" then
      return out
    end
    local calls = {}
    for _, call in ipairs(out.tool_calls) do
      if type(call) == "table" and type(call.id) == "string"
          and type(call.name) == "string" then
        local arguments = call.arguments
        if type(arguments) == "string" then
          local decoded_ok, decoded = pcall(json.decode, arguments)
          if not decoded_ok then
            error("openai-provider: canonical tool arguments are malformed JSON")
          end
          arguments = decoded
        end
        if type(arguments) ~= "table" or json_data.is_array(arguments) then
          error("openai-provider: canonical tool arguments must be a JSON object")
        end
        local encoded_ok, encoded = pcall(json.encode, arguments)
        if not encoded_ok then error("openai-provider: tool arguments are not JSON-encodable") end
        arguments = encoded
        calls[#calls + 1] = {
          id = call.id,
          type = "function",
          ["function"] = { name = call.name, arguments = arguments },
        }
      else
        calls[#calls + 1] = clone_table(call)
      end
    end
    out.tool_calls = calls
    return out
  end

  -- Lower one provider-neutral invocation plus a manager-owned conversation
  -- view into the process's private completion wire shape. The returned table
  -- is for nefor.engine.deliver only; publishing it would duplicate history.
  local function complete(request, context)
    assert(type(request) == "table", "openai-provider.complete: request required")
    assert(type(request.request_id) == "string" and request.request_id ~= "",
      "openai-provider.complete: request_id required")
    assert(type(context) == "table" and type(context.messages) == "table",
      "openai-provider.complete: conversation context required")

    local body = clone_table(request)
    body.kind = kinds.completion_request
    body.provider = nil
    body.watermark = nil
    body.messages = {}
    for index, message in ipairs(context.messages) do
      body.messages[index] = context_message(message)
    end
    body.conversation_context = nil
    return body
  end

  local function cancel_completion(request_id)
    assert(type(request_id) == "string" and request_id ~= "",
      "openai-provider.cancel_completion: request_id required")
    return { kind = kinds.completion_cancel, request_id = request_id }
  end

  local function compact_context(_)
    return nil, "context compaction is not supported by " .. name
  end

  return {
    name                       = name,
    kinds                      = kinds,
    outbound                   = outbound,
    inbound                    = inbound,
    publish                    = publish,
    deliver                    = deliver,
    complete                   = complete,
    cancel_completion          = cancel_completion,
    compaction_capability      = function()
      return { kind = "unsupported", reason = "context compaction is not supported by " .. name }
    end,
    checkpoint_compatible      = function() return false end,
    compact_context            = compact_context,
    context_message            = context_message,
    maybe_inject_static_token  = maybe_inject_static_token,
  }
end

return M
