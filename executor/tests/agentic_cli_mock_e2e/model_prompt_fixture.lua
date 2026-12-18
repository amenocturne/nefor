return function(phase, actors)
  if phase ~= "actor-start" then return actors end
  local scenario = "__CASE__"
  local envelope = require("core.envelope")
  local function publish(body) envelope.emit_as("prompt-observer", nil, body) end
  local function actor(name)
    for _, spec in ipairs(actors) do if spec.name == name then return spec end end
    error("missing " .. name)
  end

  if scenario == "reject" then
    local manager = actor("conversation-manager")
    local receive = manager.receive_msg
    manager.receive_msg = function(entry, ...)
      local ev = require("core.event").decode(entry)
      local env = ev and ev.decoded
      local body = env and env.body
      if body and body.kind == "conversation.provider.invoke.request"
          and body.model == "prompt-probe" then
        body.context_watermark = body.context_watermark + 1
        local copy = {}
        for k, v in pairs(entry) do copy[k] = v end
        copy.payload = nefor.json.encode(env)
        return receive(copy, ...)
      end
      return receive(entry, ...)
    end
  end

  -- Observe native replies before the compositor discards cancelled IDs.
  local provider = actor("mock-plugin")
  local inbound = provider.from_plugin_lines
  provider.from_plugin_lines = function(lines)
    for _, line in ipairs(lines) do
      local ok, b = pcall(nefor.json.decode, line)
      if ok and type(b) == "table" and (b.kind == "mock-plugin.probe"
          or (b.kind == "mock-plugin.completion.event" and b.result and b.result.text == "late")) then
        publish { kind = "test.native", request_id = b.request_id, operation = b.operation or b.event,
          request = b.request, result = b.result }
      end
    end
    return inbound(lines)
  end

  local fire, request
  actors[#actors + 1] = { name = "prompt-observer", receive_msg = function(entry)
    local ev = require("core.event").decode(entry)
    if not ev or ev.decoded.type ~= "event" then return end
    local b = ev.body
    local kind = b.kind or ""
    if kind:match("^graph%.node%.") or kind:match("^conversation%.fact%.")
        or kind:match("^conversation%.provider%.") or kind == "test.native" then
      local file = assert(io.open("prompt.jsonl", "a"))
      file:write(entry.payload, "\n")
      file:close()
    end
    if scenario ~= "interrupt" then return end
    if kind == "graph.node.model_prompt" and not fire then fire = b end
    if kind == "conversation.provider.invoke.request" and b.model == "prompt-probe" and not request then
      request = b
    end
    if not request or b.request_id ~= request.request_id then return end
    if kind == "conversation.provider.event" and b.event == "text_delta" then
      publish { kind = "graph.node.cancel", reason = "interrupt", run_id = fire.run_id, node_id = fire.node_id }
    elseif kind == "test.native" and b.operation == "completed" then
      publish { kind = "conversation.provider.event.reported", event = "completed", result = b.result,
        provider = request.provider, conversation_id = request.conversation_id, request_id = request.request_id }
    end
  end }
  return actors
end
