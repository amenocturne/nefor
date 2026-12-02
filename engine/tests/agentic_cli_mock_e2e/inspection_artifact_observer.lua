local envelope = require("core.envelope")
local protocol = require("nefor.conversation_protocol")
local call = "native-advertised-output"
local json = nefor.json
local path, conversation, expected, requested
local function inspect(id)
  envelope.emit_as("fixture-inspector", nil, protocol.tool_result_request {
    request_id = id, conversation_id = conversation, tool_call_id = call,
  })
end
nefor.bus.on_event(protocol.fact_recorded.kind, function(entry, before_attachment)
  if before_attachment or entry.historical or entry.origin ~= "step" then return end
  local env = json.decode(entry.payload)
  local event = env.body.event
  if env.from ~= "conversation-manager" or event.kind ~= "tool_result_recorded" then return end
  if type(event.full_tool_output_path) ~= "string" then return end
  assert(not path)
  path, conversation = event.full_tool_output_path, event.conversation_id
  assert(nefor.fs.exists(path))
  local dump = assert(io.open(path, "rb"))
  local content = assert(dump:read("*a")); assert(dump:close())
  assert(#content > 32768 and content:find("only-in-dump-tail", 1, true))
end)
nefor.bus.on_event(protocol.projection_delta.kind, function(entry, before_attachment)
  if before_attachment or entry.historical or not path or requested then return end
  local env = json.decode(entry.payload)
  if env.from ~= "conversation-manager" or env.body.replay then return end
  for _, ready in ipairs(env.body.change.tool_result_ready_ids or {}) do
    if ready == call then requested = true; inspect("artifact-present"); return end
  end
end)
nefor.bus.on_event(protocol.tool_result_reply.kind, function(entry, before_attachment)
  if before_attachment or entry.historical or not requested then return end
  local env = json.decode(entry.payload)
  local body = env.body
  if env.from ~= "conversation-manager" or body.conversation_id ~= conversation or body.tool_call_id ~= call then return end
  assert(body.error == nil and type(body.text) == "string")
  if body.request_id == "artifact-present" then
    assert(expected == nil and body.full_tool_output_unavailable == nil)
    expected = body.text
    assert(os.remove(path)); assert(not nefor.fs.exists(path))
    inspect("artifact-unlinked")
  elseif body.request_id == "artifact-unlinked" then
    assert(body.text == expected and body.full_tool_output_unavailable == true)
    local f = assert(io.open("inspection-unlinked.ready", "wb"))
    assert(f:write(expected)); assert(f:close())
  else
    error("unexpected inspection correlation")
  end
end)
