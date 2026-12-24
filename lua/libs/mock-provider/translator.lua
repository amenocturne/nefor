-- Mock scripts speak the OpenAI completion protocol, but can also listen to
-- unrelated bus events and publish their own messages with emit_raw.
local openai = require("libs.compositors.openai-translator")
local chat = require("nefor.chat_protocol")
local session = require("nefor.session_protocol")

local function copy(body)
  local result = {}
  for key, value in pairs(body) do result[key] = value end
  return result
end

-- How MAG, the gate and the file tools settle one file call between themselves. No
-- script has a use for it.
local function about_a_file_call(body)
  return body.file_approval_id or body.file_approval or body.kind == "tool.file_allowed"
    or body.kind:match("%.file%.%a+$")
end

local function translator(name)
  local wire = openai.translator(name)
  local kinds = wire.kinds
  local inbound, outbound = wire.inbound, wire.outbound

  function wire.inbound(env)
    if type(env) ~= "table" or env.type ~= "event" or type(env.body) ~= "table"
        or env.from == name then return nil end
    local kind = env.body.kind
    if about_a_file_call(env.body) then return nil end
    if kind == kinds.completion_request or kind == kinds.completion_cancel
        or kind == chat.submitted.kind or kind == chat.interrupt_all.kind
        or kind == chat.compaction_requested.kind then return nil end

    -- A control addressed to another provider must not fall through to the script.
    if kind == chat.auth_set.kind or kind == chat.login_requested.kind
        or kind == chat.logout_requested.kind or kind == chat.model_list_requested.kind
        or kind == session.model_selected.kind or kind == session.reasoning_selected.kind then
      return inbound(env)
    end
    local body = copy(env.body)
    if kind == chat.cancel_requested.kind then body.kind = name .. ".interrupt" end
    return body
  end

  function wire.outbound(env)
    if type(env) ~= "table" or env.type ~= "event" or type(env.body) ~= "table" then return nil end
    local kind = env.body.kind
    if kind == kinds.ready or kind == kinds.goodbye then return nil end
    local translated = outbound(env)
    -- Invalid completion events and model-less hellos are not raw messages.
    if translated or kind == kinds.completion_event or kind == kinds.hello then return translated end
    return copy(env.body)
  end

  return wire
end

return { translator = translator }
