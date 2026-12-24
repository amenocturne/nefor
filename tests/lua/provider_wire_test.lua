package.path = _repo_root .. "/plugins/openai/lua/?/init.lua;" .. _repo_root .. "/plugins/chatgpt/lua/?/init.lua;"
  .. package.path
local manager = require("libs.conversation-manager")
local projection = require("libs.conversation-manager.projection")
local domain = manager.domain
local store = manager.new()
local json = nefor.json
local serial = 0
local function add(kind, fields)
  serial = serial + 1
  local fact = { event_id = "wire:" .. serial, conversation_id = "wire", kind = kind }
  for key, value in pairs(fields or {}) do fact[key] = value end
  local value, err = store:append(fact)
  assert(value, err and err.code)
  return value
end
local function message(id, role, content, extra)
  local fields = { message_id = id, role = role }
  for key, value in pairs(extra or {}) do fields[key] = value end
  add("message_started", fields)
  add("content_chunk_appended", { message_id = id,
    chunk = { kind = type(content) == "table" and "structured" or "text", data = content } })
  add("message_completed", { message_id = id })
end
local opaque = { provider = "chatgpt", model = "model",
  format = "chatgpt.responses.output_items.v1",
  artifact = { items = {{ type = "reasoning", encrypted_content = "sealed", extra = { unknown = true } }} } }
local function compact(id, cutoff)
  local c = store:peek("wire")
  local binding = { request_id = id, provider = "chatgpt", model = "model",
    epoch_id = domain.policy_state(c).epoch_id, history_id = c.head,
    context_watermark = c.last_sequence, trigger = "manual", history_cutoff = cutoff }
  add("context_compaction_requested", binding)
  binding.checkpoint = { provider = "chatgpt", model = "model", format = "chatgpt.responses.compaction.v1",
    artifact = { items = {{ type = "compaction", encrypted_content = "checkpoint", extra = { unknown = true } }} } }
  binding.compatibility = { provider = "chatgpt", model = "model", format = binding.checkpoint.format }
  add("context_compaction_completed", binding)
end
add("created", { provenance = { provider = "chatgpt", model = "model", purpose = "lead" } })
message("system", "system", "instructions")
-- A prefix checkpoint leaves the large tool result in the tail, rather than
-- making the regression pass by compacting away its media.
compact("prefix", 1)
add("message_started", { message_id = "call", role = "assistant" })
add("tool_exchange_started", { exchange_id = "exchange", message_id = "call", tool_name = "read_image" })
add("tool_call_completed", { exchange_id = "exchange",
  call = { id = "image-call", name = "read_image", arguments = { path = "synthetic.png" } } })
local image = { type = "media", media_type = "image/png", filename = "synthetic.png",
  data = string.rep("A", 4096) }
add("tool_result_recorded", { exchange_id = "exchange", result = image })
add("message_completed", { message_id = "call", provider_context = opaque })
-- A tool message takes its content from the exchange's recorded settlement.
add("message_started", { message_id = "image", role = "tool", tool_call_id = "image-call", tool_name = "read_image" })
add("message_completed", { message_id = "image" })
message("question", "user", "continue from this image")
local question = "question"

-- What the plugin writes to its program for a request that the bus asks for.
local function check(context, plugin, compatible)
  local before = json.encode(context)
  local expected = compatible and context.tail_messages or context.messages
  local lines = {}
  nefor.spawn = function()
    return { write = function(_, line)
      lines[#lines + 1] = line
      return true
    end }
  end
  local client = require(plugin).start { name = "chatgpt", base_url = "http://unused" }
  local side = require("libs.compositors.provider").agent_side("chatgpt", client, {
    conversations = { context = function() return context end },
  })
  side.handle { kind = "conversation.provider.invoke", approval_policy = "Default", request_id = "request",
    provider = "chatgpt", model = "model", conversation_id = "wire", tools = { "read_image" } }
  assert(#lines == 1)
  local request = json.decode(lines[1]).body
  if compatible then
    assert(domain.equal(request.checkpoint, context.compaction.checkpoint.artifact.items))
  else
    assert(request.checkpoint == nil)
  end
  assert(#request.messages == #expected)
  local _, copies = lines[1]:gsub(image.data, "")
  assert(copies == 1, "the line carries the media once")
  local saw_image, saw_opaque = false, false
  for index, source in ipairs(expected) do
    local wire = request.messages[index]
    assert(wire.role == source.role and domain.equal(wire.content, source.content))
    assert(wire.tool_call_id == source.tool_call_id)
    assert(domain.equal(wire.provider_context, source.provider_context))
    assert(wire.chunks == nil and wire.structured == nil and wire.text == nil and wire.history_id == nil)
    if source.role == "tool" then
      assert(wire.content.data == image.data and wire.content.media_type == image.media_type)
      saw_image = true
    elseif source.id == "call" then
      local call = wire.tool_calls[1]
      assert(call.id == "image-call")
      local called = call["function"] or call
      local arguments = called.arguments
      if type(arguments) == "string" then arguments = json.decode(arguments) end
      assert(called.name == "read_image" and domain.equal(arguments, { path = "synthetic.png" }))
      assert(domain.equal(wire.provider_context, opaque))
      saw_opaque = true
    end
  end
  assert(saw_image and saw_opaque)
  assert(json.encode(context) == before, "a request must not change the conversation")
end

local context = projection.context(store:peek("wire"))
check(context, "chatgpt", true)
check(context, "openai", false)
local no_checkpoint = domain.copy(context)
no_checkpoint.compaction = nil
check(no_checkpoint, "chatgpt", false)
for _, field in ipairs({ "provider", "model", "format" }) do
  local incompatible = domain.copy(context)
  incompatible.compaction.checkpoint[field] = "incompatible"
  check(incompatible, "chatgpt", false)
end
-- Rewind drops a newer checkpoint and the latest prompt, but retains the
-- earlier image and compatible prefix checkpoint. Continue still carries one history.
compact("later", 4)
add("rewind_committed", { target_history_id = question, expected_head = store:peek("wire").head })
local rewound = projection.context(store:peek("wire"))
assert(rewound.compaction.request_id == "prefix")
assert(#rewound.messages == 3)
check(rewound, "chatgpt", true)
check(rewound, "openai", false)
-- Rewind is append-only: the original media settlement remains canonical.
assert(store:peek("wire").exchange_by_id.exchange.result.data == image.data)
