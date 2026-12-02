local protocol = require("nefor.conversation_protocol")
local call = "native-advertised-output"
local cold = os.getenv("NEFOR_PRIVATE_INSPECTOR_PHASE") == "cold"
local conversation, exchange, path, preview, requested
local count, last_fence = 0, 0
local function receipt(filename, text)
  local f = assert(io.open(filename, "ab")); assert(f:write(text, "\n")); assert(f:close())
end
local function inspect(id)
  nefor.emit_raw(protocol.tool_result_request.kind, { request_id = id, conversation_id = conversation, tool_call_id = call })
end
nefor.on_shutdown(function() if cold then receipt("cold-inspector.shutdown", "clean") end end)
nefor.on_ready_ok(function() nefor.emit_raw("nefor-tui.hello", {}) end)
nefor.on("fixture.inspector_fence", function(body)
  if cold then return end -- ordinary fences can replay; replies must never replay
  assert(body.occurrence == last_fence + 1)
  last_fence = body.occurrence
  receipt("native-inspector-order.txt", "fence " .. last_fence)
end)
nefor.on(protocol.fact_recorded.kind, function(body, env)
  if cold or body.replay or body.duplicate or env.from ~= "conversation-manager" then return end
  local event = body.event
  if event.kind == "tool_exchange_started" and event.tool_call_id == call then
    assert(not exchange)
    conversation, exchange = event.conversation_id, event.exchange_id
  elseif exchange and event.kind == "tool_result_recorded" and event.exchange_id == exchange
      and event.conversation_id == conversation then
    assert(not path)
    path = assert(event.full_tool_output_path)
    local data = assert(os.getenv("XDG_DATA_HOME"))
    assert(path:sub(1, #data + 1) == data .. "/" and path:find("/tool-results/", 1, true))
    local dump = assert(io.open(path, "rb"))
    local full = assert(dump:read("*a")); assert(dump:close())
    assert(#full > 32768 and full:find("only-in-dump-tail", 1, true))
  end
end)
nefor.on(protocol.projection_delta.kind, function(body, env)
  if cold or body.replay or requested or not path or env.from ~= "conversation-manager"
      or body.conversation_id ~= conversation then return end
  for _, ready in ipairs(body.change.tool_result_ready_ids or {}) do
    if ready == call then requested = true; inspect("artifact-present"); return end
  end
end)
nefor.on(protocol.tool_result_reply.kind, function(body, env)
  receipt(cold and "cold-inspector.receipts" or "live-inspector.receipts", tostring(body.request_id))
  count = count + 1
  assert(not cold and requested and env.from == "conversation-manager")
  assert(body.conversation_id == conversation and body.tool_call_id == call)
  assert(last_fence == count and body.error == nil and type(body.text) == "string")
  assert(body.text:find("visible-artifact-prefix", 1, true) and not body.text:find("only-in-dump-tail", 1, true))
  receipt("native-inspector-order.txt", "reply " .. count)
  if count == 1 then
    assert(body.request_id == "artifact-present" and body.full_tool_output_unavailable == nil)
    preview = body.text
    local before = assert(io.open("native-artifact-present.bin", "wb"))
    assert(before:write(preview)); assert(before:close())
    assert(os.remove(path)); assert(not io.open(path, "rb"))
    inspect("artifact-unlinked")
  elseif count == 2 then
    assert(body.request_id == "artifact-unlinked" and body.full_tool_output_unavailable == true and body.text == preview)
    local after = assert(io.open("inspection-unlinked.pending", "wb"))
    assert(after:write(body.text)); assert(after:close())
    assert(os.rename("inspection-unlinked.pending", "inspection-unlinked.ready"))
  else
    error("unexpected private native reply")
  end
end)
