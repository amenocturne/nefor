-- What a provider says while it answers: text, reasoning, tools it runs itself,
-- and attempts it gives up. It is written to the conversation as it comes, so the
-- chat can show it.
--
-- A tool the provider runs itself, such as a web search, is part of the answer.
-- The graph runs only the calls the answer ends with.
local utf8_prefix = require("nefor.utf8_prefix")
local M = {}

-- Forget what was streamed: for a new request, or a new attempt at one.
function M.reset(turn)
  turn.message = nil    -- the answer in the conversation, once something of it came
  turn.text = {}        -- the pieces of its text
  turn.streamed_calls = {}
  turn.native, turn.native_order = {}, {} -- the tools the provider runs, by call id and in order
end

-- The answer in the conversation. It starts with the first thing to write.
function M.message(turn)
  turn.message = turn.message or turn.recorder:start_message("assistant")
  return turn.message
end

local MAX_ERROR = 160 -- what the conversation keeps of a failed tool's error

local function settle(recorder, call, result, err)
  if call.settled then return end
  call.settled = true
  recorder:append_tool_arguments(call.exchange, call.args)
  recorder:complete_tool_call(call.exchange, call.id, call.name, call.args)
  if err == nil then return recorder:record_tool_result(call.exchange, result) end
  local text, cut = utf8_prefix.take(tostring(err), MAX_ERROR)
  recorder:record_tool_error(call.exchange, cut and text .. "…" or text)
end

-- The answer is over. A tool that hasn't ended by now never will.
function M.close(turn, why)
  for _, call in ipairs(turn.native_order) do settle(turn.recorder, call, nil, why) end
end

local function native_call(turn, body)
  local call = turn.native[body.tool_call_id]
  if not call then
    local message = M.message(turn)
    call = { id = body.tool_call_id, name = body.name, args = {},
      exchange = message .. ":native-exchange:" .. #turn.native_order + 1 }
    turn.native[call.id] = call
    turn.native_order[#turn.native_order + 1] = call
    turn.recorder:start_tool_exchange(message, call.exchange, call.id, call.name)
  end
  return call
end

local on = {}

function on.tool_execution_started(turn, body)
  local call = native_call(turn, body)
  for key, value in pairs(body.arguments or {}) do call.args[key] = value end
end

function on.tool_execution_completed(turn, body)
  local call = native_call(turn, body)
  call.args = body.arguments or call.args
  -- Without a result yet, another event brings it.
  if body.result ~= nil then settle(turn.recorder, call, body.result) end
end

function on.tool_execution_failed(turn, body)
  local call = native_call(turn, body)
  call.args = body.arguments or call.args
  settle(turn.recorder, call, nil, body.error or "provider tool execution failed")
end

-- The provider starts over. What it had said doesn't count.
function on.attempt_discarded(turn, body)
  M.close(turn, "provider attempt discarded before native tool execution completed")
  if turn.message then turn.recorder:interrupt_message(turn.message, body, "discarded") end
  M.reset(turn)
end

function on.retry(turn, body)
  on.attempt_discarded(turn, body)
  -- `error` can quote the provider's response; `failure_message` never does.
  turn.recorder:retry(body.failure_message or "provider retry", body)
end

function on.retry_decision(turn, body)
  if body.retry then on.retry(turn, body) end
end

function on.tool_call(turn, body)
  turn.streamed_calls[#turn.streamed_calls + 1] = body
end

function on.text_delta(turn, body)
  if body.text == "" then return end
  turn.text[#turn.text + 1] = body.text
  turn.recorder:content(M.message(turn), "text", body.text)
end

function on.reasoning_delta(turn, body)
  if body.text ~= "" then turn.recorder:content(M.message(turn), "reasoning", body.text) end
end

function M.observe(turn, body)
  if on[body.event] then on[body.event](turn, body) end
end

return M
