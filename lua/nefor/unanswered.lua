-- When the Lua code of an actor raises an error, whoever asked the actor for something would wait
-- forever. This tells them that their request has failed. The error goes on to the executor as
-- before, which logs it and shows it.
--
-- `guard` knows which requests an actor answers. In a later callback, the callback itself knows
-- who is still waiting and can say what to send with `on_error`.
local action = require("nefor.action_protocol")
local conversation = require("nefor.conversation_protocol")
local emit_as = require("core.envelope").emit_as
local error_value = require("nefor.error")
local provider = require("nefor.provider_protocol")
local tool = require("nefor.tool_protocol")

local M = {}

local function problem_of(message) return { code = "lua_error", message = message } end

local function failed_event(name, body, message)
  if body.provider ~= name then return end
  return provider.event { event = "failed", provider = name, request_id = body.request_id,
    conversation_id = body.conversation_id, message = message, error = problem_of(message) }
end

-- By the kind of the request: the answer that says it has failed, or nothing when another actor
-- was asked.
local failure = {
  [provider.generate.kind] = failed_event,
  [provider.compact.kind] = failed_event,
  [conversation.compaction_prepare_request.kind] = function(name, body, message)
    if body.provider ~= name then return end
    return conversation.compaction_prepared { provider = name, request_id = body.request_id,
      outcome = { kind = "Error", error = problem_of(message) } }
  end,
  [action.request.kind] = function(name, body, message, from)
    if body.executor == name then return action.result { id = body.id, caller = from, error = message } end
  end,
}

-- These have the name of the actor in their kind. MAG sends the last one (libs/compositors/tools.lua).
local CALLS = { ".tool.prepare", ".tool.invoke", ".file.execute" }

local function failure_of(name, body, message, from)
  if failure[body.kind] then return failure[body.kind](name, body, message, from) end
  for _, call in ipairs(CALLS) do
    if body.kind == name .. call then return tool.result { id = body.id, error = message } end
  end
end

--   local _ <close> = unanswered.on_error(call.err)
-- Closing sees the error on its way, so the traceback in the log stays whole. A pcall would cut it.
function M.on_error(fail)
  return setmetatable({}, { __close = function(_, raised)
    if raised ~= nil then fail(error_value.without_traceback(raised)) end
  end })
end

-- `work`, for the actor `name`. When it raises, `asked` is given the same argument, and returns the
-- request that it was working on and who sent that, or nothing.
function M.guard(name, asked, work)
  local argument
  local watch = M.on_error(function(problem)
    local body, from = asked(argument)
    local message = ("%s has a bug in its Lua code: %s"):format(name, problem)
    local answer = body and failure_of(name, body, message, from)
    if answer then emit_as(name, nil, answer) end
  end)
  return function(given)
    argument = given
    local _ <close> = watch
    work(given)
  end
end

return M
