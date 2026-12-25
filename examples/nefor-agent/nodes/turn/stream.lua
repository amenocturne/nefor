-- What a provider says while it answers: text, reasoning, calls of tools and attempts it
-- gives up. It is written to the conversation as it comes, so the chat can show it.
local M = {}

-- Forget what was streamed: for a new request, or a new attempt at one.
function M.reset(turn)
  turn.message = nil    -- the answer in the conversation, once something of it came
  turn.text = {}        -- the pieces of its text
  turn.streamed_calls = {}
end

-- The answer in the conversation. It starts with the first thing to write.
function M.message(turn)
  turn.message = turn.message or turn.recorder:start_message("assistant")
  return turn.message
end

local on = {}

-- The provider starts over. What it had said doesn't count.
function on.retry(turn, body)
  if turn.message then turn.recorder:interrupt_message(turn.message, body, "discarded") end
  M.reset(turn)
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
