local protocol = require("nefor.conversation_protocol")
local refs, ready, requested, received, last_fence = {}, 0, false, 0, 0
local ids = {}
local cold = os.getenv("NEFOR_PRIVATE_INSPECTOR_PHASE") == "cold"
local function receipt(filename, text)
  local handle = assert(io.open(filename, "ab"))
  assert(handle:write(text, "\n")); assert(handle:close())
end
nefor.on_shutdown(function()
  if cold then receipt("cold-inspector.shutdown", "clean") end
end)
local function record(kind, number)
  local handle = assert(io.open("native-inspector-order.txt", "ab"))
  assert(handle:write(kind, " ", number, "\n")); assert(handle:close())
end
nefor.on_ready_ok(function() nefor.emit_raw("nefor-tui.hello", {}) end)
nefor.on("fixture.inspector_fence", function(body)
  assert(body.occurrence == last_fence + 1)
  last_fence = body.occurrence
  record("fence", last_fence)
end)
nefor.on(protocol.projection_delta.kind, function(body, env)
  if body.replay or requested or env.from ~= "conversation-manager" then return end
  for _, call in ipairs(body.change.tool_result_ready_ids or {}) do
    local index = tonumber(call:match("^fixture%-canonical%-tool([1-4])$"))
    if index and not refs[index] then
      refs[index] = { request_id = "private-inspection-" .. index, conversation_id = body.conversation_id, tool_call_id = call }
      ready = ready + 1
    end
  end
  if ready ~= 4 then return end
  requested = true
  for i, ref in ipairs(refs) do
    ids[ref.request_id] = i
    nefor.emit_raw(protocol.tool_result_request.kind, ref)
  end
end)
nefor.on(protocol.tool_result_reply.kind, function(body, env)
  -- Log the receipt before any assertion can terminate the peer.
  receipt(cold and "cold-inspector.receipts" or "live-inspector.receipts", tostring(body.request_id))
  assert(not cold, "unexpected direct reply in a fresh cold peer")
  assert(env.from == "conversation-manager")
  local index = assert(ids[body.request_id], "unexpected or duplicate private reply")
  ids[body.request_id] = nil
  assert(body.tool_call_id == refs[index].tool_call_id and body.conversation_id == refs[index].conversation_id)
  assert(type(body.text) == "string" and body.error == nil)
  assert(last_fence >= index, "private reply reached peer before its ordered fence")
  local f = assert(io.open("native-inspector-" .. index .. ".bin", "wb"))
  assert(f:write(body.text)); assert(f:close())
  record("reply", index)
  received = received + 1
  if received == 4 then
    local ack = assert(io.open("native-inspector.ready", "wb"))
    assert(ack:close())
  end
end)
