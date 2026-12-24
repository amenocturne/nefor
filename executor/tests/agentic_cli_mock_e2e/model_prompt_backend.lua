local mock = require("libs.mock-provider")
local scenario = "__CASE__"
local program = [=[
__PROGRAM__
]=]
local held, cancelled
local receipts = {}

nefor.on_ready(function()
  nefor.emit("hello", { model = "mock-model" })
  nefor.emit("auth.status", { state = "connected" })
end)

local function complete(id, model, text, calls)
  nefor.emit("completion.event", { request_id = id, event = "completed", model = model,
    result = { text = text, tool_calls = calls, finish_reason = calls and "tool_calls" or "stop" } })
end

nefor.on(nefor.name .. ".completion.cancel", function(body)
  nefor.emit("probe", { operation = "cancel", request_id = body.request_id })
  if held == body.request_id then cancelled = held end
end)

nefor.on(nefor.name .. ".completion.request", function(body)
  local request = body.request or body
  local id = body.request_id
  if request.model == "prompt-probe" then
    nefor.emit("probe", { operation = "generate", request_id = id, request = request })
    if scenario == "interrupt" and not held then
      held = id
      nefor.emit("completion.event", { request_id = id, event = "text_delta", text = "partial" })
      return
    end
    nefor.emit("completion.event", { request_id = id, event = "text_delta", text = "answer" })
    return complete(id, request.model, "answer")
  end

  local messages = (request.input or request).messages
  local last = messages[#messages]
  if last.name == "mag-apply" or last.tool_name == "mag-apply" then
    receipts[#receipts + 1] = last.content
    -- Withhold even the late result until the graph has already returned to the lead.
    if cancelled and #receipts == 1 then complete(cancelled, "prompt-probe", "late") end
  elseif last.role ~= "user" or #receipts ~= 0 then
    return nefor.emit("completion.event", { request_id = id, event = "error", message = "expected mag-apply receipt" })
  end
  if #receipts == 0 or (scenario == "interrupt" and #receipts == 1) then
    local call = mock.tool_calls {{ id = "apply-" .. #receipts, name = "mag-apply",
      arguments = { file = "probe" .. #receipts .. ".mag", content = program } }}
    return complete(id, request.model, "", call.tool_calls)
  end
  local answer = nefor.json.encode(receipts)
  nefor.emit("completion.event", { request_id = id, event = "text_delta", text = answer })
  complete(id, request.model, answer)
end)
