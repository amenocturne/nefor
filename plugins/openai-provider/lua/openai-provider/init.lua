-- Translation between the shared messages and an openai-provider process.

local json = nefor.json
local chat_protocol = require("nefor.chat_protocol")
local session_protocol = require("nefor.session_protocol")
local tool_protocol = require("nefor.tool_protocol")
local json_data = require("nefor.json_copy")
local message_type = require("nefor.message_type").new

local M = {}

function M.retry_args(policy)
  assert(type(policy) == "table", "openai-provider.retry_args: policy table required")
  return { "--retry-policy", json.encode(policy) }
end

-- The Chat Completions form of a call, whose arguments are a JSON text. Nil
-- when they are not an object.
local function native_call(call)
  -- An interrupted message can hold a call that never got its ID.
  if not (call.id and call.name) then return call end
  local arguments = call.arguments
  if type(arguments) == "string" then
    local ok, decoded = pcall(json.decode, arguments)
    arguments = ok and decoded
  end
  if type(arguments) ~= "table" or json_data.is_array(arguments) then return nil end
  return { id = call.id, type = "function",
    ["function"] = { name = call.name, arguments = json.encode(arguments) } }
end

-- What the model reads of a message. A projected one also carries transcript
-- chunks and what the screen shows, which would send embedded images twice.
local MODEL_FIELDS = { "role", "content", "tool_call_id", "tool_name", "name", "tool_calls", "provider_context" }

local function context_message(message)
  local out = {}
  for _, field in ipairs(MODEL_FIELDS) do out[field] = message[field] end
  if out.role == "assistant" and out.tool_calls then
    out.tool_calls = {}
    for index, call in ipairs(message.tool_calls) do
      local native = native_call(call)
      if not native then
        return nil, { code = "invalid_tool_arguments",
          message = "The arguments recorded for tool call `" .. call.id .. "` are not a JSON object" }
      end
      out.tool_calls[index] = native
    end
  end
  return out
end

-- A conversation's messages as the process takes them, or `nil, err`.
function M.context_messages(messages)
  local out = json.mark_array({})
  for index, message in ipairs(messages) do
    local err
    out[index], err = context_message(message)
    if err then return nil, err end
  end
  return out
end

function M.translator(name)
  local prefix = name .. "."
  local kinds = {
    auth_status = prefix .. "auth.status",
    auth_set = prefix .. "auth.set",
    models_listed = prefix .. "models.listed",
    models_list_requested = prefix .. "models.list_requested",
    model_set = prefix .. "model.set",
    model_set_ack = prefix .. "model.set_ack",
    reasoning_set = prefix .. "reasoning.set",
    reasoning_set_ack = prefix .. "reasoning.set_ack",
    turn_error = prefix .. "turn.error",
    completion_request = prefix .. "completion.request",
    completion_cancel = prefix .. "completion.cancel",
    completion_event = prefix .. "completion.event",
    hello = prefix .. "hello",
    ready = prefix .. "ready",
    goodbye = prefix .. "goodbye",
    login_requested = prefix .. "login_requested",
    logout_requested = prefix .. "logout_requested",
  }

  -- What the process says about itself. The bus needs to know who said it.
  local announcements = {
    [kinds.auth_status] = chat_protocol.auth_status,
    [kinds.models_listed] = chat_protocol.models_listed,
    [kinds.model_set_ack] = session_protocol.model_selection_ack,
    [kinds.reasoning_set_ack] = session_protocol.reasoning_selection_ack,
  }

  local function outbound(env)
    local body = env.body
    if body.kind == kinds.hello and (body.model or "") ~= "" then
      return session_protocol.model_selection_ack {
        provider = name, model = body.model, selection_origin = "provider_boot" }
    end
    local announcement = announcements[body.kind]
    if not announcement then return nil end
    local public = announcement(body)
    public.provider = name
    return public
  end

  -- What the person asks of this provider. Model requests and compactions
  -- never come this way: the actor builds them itself.
  local commands = {
    [chat_protocol.auth_set.kind] = function(body) return { kind = kinds.auth_set, token = body.token } end,
    [chat_protocol.login_requested.kind] = function() return { kind = kinds.login_requested } end,
    [chat_protocol.logout_requested.kind] = function() return { kind = kinds.logout_requested } end,
    [chat_protocol.model_list_requested.kind] = function() return { kind = kinds.models_list_requested } end,
    [session_protocol.model_selected.kind] = function(body) return { kind = kinds.model_set, model = body.model } end,
    [session_protocol.reasoning_selected.kind] = function(body)
      return { kind = kinds.reasoning_set, effort = body.effort or body.reasoning_effort }
    end,
  }

  local function inbound(env)
    local body = env.body
    -- The process keeps the catalog of tools a request can name.
    if body.kind == tool_protocol.registered.kind then return body end
    local command = commands[body.kind]
    return command and body.provider == name and command(body) or nil
  end

  -- `true` once the line is queued for the process, or `nil, err`.
  local function deliver(body)
    return nefor.engine.deliver(name, json.encode({ from = "engine", body = body }))
  end

  local function complete(request, context)
    local messages, err = M.context_messages(context.messages)
    if not messages then return nil, err end
    local body = message_type(kinds.completion_request)(request)
    body.messages = messages
    return body
  end

  local function cancel_completion(request_id)
    return { kind = kinds.completion_cancel, request_id = request_id }
  end

  return {
    kinds = kinds,
    outbound = outbound,
    inbound = inbound,
    deliver = deliver,
    complete = complete,
    cancel_completion = cancel_completion,
    compaction_capability = function()
      return { kind = "unsupported", reason = "context compaction is not supported by " .. name }
    end,
  }
end

return M
