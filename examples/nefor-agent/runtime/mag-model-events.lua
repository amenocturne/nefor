-- Provider-native tools are observations on the streaming assistant, never
-- requests for graph execution. Only external calls wait for a terminal batch.
local json = require("nefor.json_copy")
local M = {}

function M.reset(turn)
  turn.message, turn.chunks, turn.observed = nil, {}, {}
  turn.native, turn.order = {}, {}
end

function M.assistant(turn)
  turn.message = turn.message or turn.recorder:start_message("assistant")
  return turn.message
end

local function diagnostic(reason)
  local text = tostring(reason)
  local length = utf8.len(text)
  if not length then return "<invalid UTF-8 diagnostic>" end
  if length <= 160 then return text end
  return text:sub(1, utf8.offset(text, 161) - 1) .. "…"
end

local function settle(recorder, exchange, result, reason)
  if exchange.settled then return end
  exchange.settled = true
  recorder:append_tool_arguments(exchange.id, exchange.args)
  recorder:complete_tool_call(exchange.id, exchange.call, exchange.name, exchange.args)
  if reason ~= nil then recorder:record_tool_error(exchange.id, diagnostic(reason))
  else recorder:record_tool_result(exchange.id, result) end
end

function M.close(turn, reason)
  for _, exchange in ipairs(turn.order) do settle(turn.recorder, exchange, nil, reason) end
end

local function native(turn, body)
  local call, name = body.tool_call_id, body.name
  if type(call) ~= "string" or call == "" or type(name) ~= "string" or name == "" then return end
  local exchange = turn.native[call]
  if not exchange then
    local message = M.assistant(turn)
    local id = message .. ":native-exchange:" .. (#turn.order + 1)
    exchange = { id = id, call = call, name = name, args = {} }
    turn.native[call] = exchange
    turn.order[#turn.order + 1] = exchange
    turn.recorder:start_tool_exchange(message, id, call, name)
  end
  if exchange.settled then return end
  local args = body.arguments
  if type(args) == "table" and not json.is_array(args) then
    if body.event ~= "tool_execution_started" then exchange.args = {} end
    for key, value in pairs(args) do exchange.args[key] = json.copy(value) end
  end
  if body.event == "tool_execution_failed" then
    settle(turn.recorder, exchange, nil, body.error or "provider tool execution failed")
  elseif body.event == "tool_execution_completed" and body.result ~= nil then
    settle(turn.recorder, exchange, body.result)
  end
end

function M.observe(turn, body)
  local event = body.event
  if event == "tool_execution_started" or event == "tool_execution_completed" or event == "tool_execution_failed" then
    native(turn, body)
  elseif event == "attempt_discarded" or event == "retry" or (event == "retry_decision" and body.retry == true) then
    M.close(turn, "provider attempt discarded before native tool execution completed")
    if turn.message then turn.recorder:interrupt_message(turn.message, body, "discarded") end
    M.reset(turn)
    if event ~= "attempt_discarded" then
      -- `error` can quote the upstream's response; `failure_message` never does.
      turn.recorder:retry(body.failure_message or "provider retry", body)
    end
  elseif event == "tool_call" then
    turn.observed[#turn.observed + 1] = body
  elseif event == "text_delta" or event == "reasoning_delta" then
    if type(body.text) ~= "string" or body.text == "" then return end
    local text = event == "text_delta"
    if text then turn.chunks[#turn.chunks + 1] = body.text end
    turn.recorder:content(M.assistant(turn), text and "text" or "reasoning", body.text)
  end
end

return M
