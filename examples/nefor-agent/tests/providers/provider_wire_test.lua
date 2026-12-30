-- A conversation with a picture, a sealed thought and a checkpoint, as the plugins of the
-- providers write it to their programs.
package.path = _repo_root .. "/plugins/openai/lua/?/init.lua;" .. _repo_root .. "/plugins/chatgpt/lua/?/init.lua;"
  .. package.path
local agent_side = require("runtime.provider_actor").agent_side
local json = nefor.json

local TALK, NAME = "wire", "chatgpt"
local PICTURE = string.rep("A", 4096)
local SEALED = { provider = NAME, model = "model", format = "chatgpt.responses.output_items.v1",
  artifact = { items = { { type = "reasoning", encrypted_content = "sealed", extra = { unknown = true } } } } }

local function checkpoint(content, changed)
  local value = { provider = NAME, model = "model", format = "chatgpt.responses.compaction.v1",
    artifact = { items = { { type = "compaction", encrypted_content = content, extra = { unknown = true } } } } }
  for key, other in pairs(changed or {}) do value[key] = other end
  return value
end

-- A provider that has read the conversation, and the lines that its plugin has written.
local function reader(plugin, bodies)
  local lines = {}
  local function spawn()
    return { write = function(_, line)
      lines[#lines + 1] = line
      return true
    end }
  end
  nefor.spawn = spawn
  local side = agent_side(NAME, require(plugin).start { name = NAME, base_url = "http://unused" }, {})
  for _, body in ipairs(bodies) do
    side.read { origin = "step", payload = json.encode { type = "event", from = "someone", body = body } }
  end
  return side, lines
end

local function added(...) return { kind = "conversation.added", conversation_id = TALK, messages = { ... } } end
local function compacted(id, value)
  return { kind = "conversation.provider.compact", conversation_id = TALK, request_id = id },
    { kind = "conversation.provider.event", event = "compacted", conversation_id = TALK, request_id = id, checkpoint = value }
end

local THOUGHT = { role = "assistant", content = "", provider_context = SEALED,
  tool_calls = { { id = "image-call", name = "read_image", arguments = { path = "synthetic.png" } } } }
local RESULT = { role = "tool", tool_call_id = "image-call", tool_name = "read_image",
  content = { type = "media", occurrence = "o1", media_type = "image/png", filename = "synthetic.png" } }
local QUESTION = { role = "user", content = "continue from this image" }

-- The checkpoint stands for the first prompt only, so the picture comes after it.
local function conversation(first_checkpoint)
  local ask, answer = compacted("first", first_checkpoint)
  return {
    { kind = "conversation.opened", conversation_id = TALK, run_id = "lead", principal = "lead", system = "instructions" },
    added { role = "user", content = "look at it" },
    ask, answer,
    { kind = "action.result", image_occurrence = "o1", output = { data = PICTURE } },
    added(THOUGHT, RESULT), added(QUESTION),
  }
end

local function roles(messages)
  local found = {}
  for i, message in ipairs(messages) do found[i] = message.role end
  return table.concat(found, " ")
end

local WHOLE, SHORT = "system user assistant tool user", "system assistant tool user"

-- What the plugin writes for a request. `sealed` is what the checkpoint in it has to hold.
local function check(plugin, bodies, expected, sealed)
  local side, lines = reader(plugin, bodies)
  side.handle { kind = "conversation.provider.invoke", approval_policy = "Default", request_id = "request",
    provider = NAME, model = "model", conversation_id = TALK, tools = {} }
  assert(#lines == 1)
  local request = json.decode(lines[1]).body
  assert(roles(request.messages) == expected, roles(request.messages))
  local _, copies = lines[1]:gsub(PICTURE, "")
  assert(copies == 1, "the line carries the picture once")
  assert((request.checkpoint and request.checkpoint[1].encrypted_content) == sealed)
  assert(not sealed or request.checkpoint[1].extra.unknown, "a checkpoint is passed on as it came")

  local thought, result = request.messages[#request.messages - 2], request.messages[#request.messages - 1]
  local call = thought.tool_calls[1]
  local called = call["function"] or call
  local arguments = type(called.arguments) == "string" and json.decode(called.arguments) or called.arguments
  assert(call.id == "image-call" and called.name == "read_image" and arguments.path == "synthetic.png")
  local item = thought.provider_context.artifact.items[1]
  assert(item.encrypted_content == "sealed" and item.extra.unknown)
  assert(result.tool_call_id == "image-call")
  assert(result.content.data == PICTURE and result.content.media_type == "image/png")
end

check("chatgpt", conversation(checkpoint("first")), SHORT, "first")
-- The others can't read a checkpoint, and neither can another model of the same service.
check("openai", conversation(checkpoint("first")), WHOLE)
for _, field in ipairs { "provider", "model", "format" } do
  check("chatgpt", conversation(checkpoint("first", { [field] = "another" })), WHOLE)
end

-- A person goes back to before the second checkpoint, so the first one counts again.
local bodies = conversation(checkpoint("first"))
table.insert(bodies, added { role = "user", content = "and now?" })
for _, body in ipairs { compacted("second", checkpoint("second")) } do table.insert(bodies, body) end
table.insert(bodies, { kind = "conversation.rewound", conversation_id = TALK, keep = 5, length = 6 })
check("chatgpt", bodies, SHORT, "first")
check("openai", bodies, WHOLE)

-- When an answer can't be handled because of a bug, its request has failed, unless it was cancelled.
local function after_a_bug(cancelled)
  local hear, said
  local function record(payload) said = json.decode(payload).body end
  nefor.engine.send = record
  local client = { stream = function(_, _, on_event)
    hear = on_event
    return { cancel = function() end }
  end }
  local side = agent_side(NAME, client, {})
  side.read { origin = "step", payload = json.encode { type = "event", from = "someone", body = conversation()[1] } }
  side.handle { kind = "conversation.provider.invoke", approval_policy = "Default", request_id = "request",
    provider = NAME, model = "model", conversation_id = TALK, tools = {} }
  if cancelled then side.handle { kind = "conversation.provider.cancel", request_id = "request", conversation_id = TALK } end
  assert(not pcall(hear, nil))
  return said
end
local failed = after_a_bug(false)
assert(failed.event == "failed" and failed.request_id == "request" and failed.conversation_id == TALK)
assert(failed.message:find("chatgpt has a bug in its Lua code: ", 1, true) and failed.error.code == "lua_error")
assert(after_a_bug(true) == nil)
