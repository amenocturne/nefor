-- Drive the example node to quiescence on each bus input. Keep receipts in
-- publication order: an append request isn't an accepted turn completion.
local handle = ...
local rows = {}
local function publish(body) rows[#rows + 1] = body end
local source = require("libs.tool").source {
  name = "basic-tools", emit = publish,
  tools = require("libs.basic-tools").tools {
    max_read_bytes = 32768, decide_write = "safe",
    invoke = function(call, capability, args)
      publish { kind = "basic-tools.capability.invoke", id = call.id, capability = capability, args = args }
    end,
  },
}
local catalog = require("runtime.mag-catalog")({ source })
local receive = require("runtime.mag-provider-round")(function(node, specs) return node.new(publish, specs) end, catalog, require("libs.model-context").new(require("libs.model-context-policy")))
return function(body)
  rows = nefor.json.mark_array({})
  if body.kind == "tool-gate.hello" then
    source.advertise("tool-gate")
  elseif body.kind == "capability.result" then
    source.result(body.id, { output = body.output, error = body.error })
  elseif not source.receive(body) then
    publish(body)
  end
  for _, row in ipairs(rows) do
    if row.kind == "conversation.fact.append" or row.kind == "conversation.provider.invoke.request"
        or row.kind == "conversation.provider.event.reported" then
      local output = handle("mag", row, "openai-provider")
      for _, event in ipairs(output.events) do publish(event.body) end
      if row.kind == "conversation.provider.invoke.request" then
        assert(#output.delivered == 1, nefor.json.encode(output))
        local request = output.delivered[1]
        assert(request.request_id == row.request_id)
        publish { kind = "native", request = request }
      end
    elseif receive then
      receive(row)
    end
  end
  return rows
end
