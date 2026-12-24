local scenario = "__CASE__"
local function publish(body) require("core.envelope").emit_as("prompt-observer", nil, body) end

-- Says on the bus what the model is asked. When the lead goes on after it cancelled its
-- node, the answer of the cancelled request comes after all.
local function watch_the_mock()
  local mock = require("libs.mock-provider")
  local start = mock.start
  local cancelled, late
  mock.start = function(options)
    local client = start(options)
    local stream = client.stream
    function client:stream(request, on_event)
      local function seen(operation, fields)
        fields.kind, fields.operation, fields.conversation_id = "test.native", operation, request.conversation
        publish(fields)
      end
      if request.model == "prompt-probe" then
        seen("generate", { request = { model = request.model, messages = request.messages,
          tools = nefor.json.mark_array(request.tools) } })
      elseif cancelled and not late then
        late = true
        cancelled("completed", { result = { text = "late", finish_reason = "stop" } })
      end
      local running = stream(self, request, on_event)
      return { cancel = function()
        seen("cancel", {})
        cancelled = seen
        running.cancel()
      end }
    end
    return client
  end
end

return function(phase, actors)
  if phase == "composition-start" then watch_the_mock() end
  if phase ~= "actor-start" then return actors end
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
    if not request then return end
    if kind == "conversation.provider.event" and b.request_id == request.request_id
        and b.event == "text_delta" then
      publish { kind = "graph.node.cancel", reason = "interrupt", run_id = fire.run_id, node_id = fire.node_id }
    elseif kind == "test.native" and b.operation == "completed"
        and b.conversation_id == request.conversation_id then
      publish { kind = "conversation.provider.event.reported", event = "completed", result = b.result,
        provider = request.provider, conversation_id = request.conversation_id, request_id = request.request_id }
    end
  end }
  return actors
end
