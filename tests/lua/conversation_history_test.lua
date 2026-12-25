-- libs/conversation-history.lua: a conversation, put together from the messages on the bus.
local conversation = require("nefor.conversation_protocol")
local history = require("libs.conversation-history")
local provider = require("nefor.provider_protocol")

local function roles(messages)
  local list = {}
  for i, message in ipairs(messages) do list[i] = message.role end
  return table.concat(list, " ")
end

local function ask(request_id, text)
  return { kind = provider.generate.kind, conversation_id = "c", request_id = request_id,
    messages = { { role = "user", content = text } } }
end
local function answer(request_id, message)
  return { kind = provider.event.kind, event = "completed", conversation_id = "c", request_id = request_id,
    message = message }
end
local function cancel(request_id)
  return { kind = provider.cancel.kind, conversation_id = "c", request_id = request_id,
    partial = { role = "assistant", content = "The first ha" } }
end

local function after(...)
  local histories = history.new()
  history.observe(histories, { kind = conversation.opened.kind, conversation_id = "c", system = "Be brief." })
  for _, body in ipairs { ... } do history.observe(histories, body) end
  return histories
end

-- The answer and the cancel can be on their way at the same time. One of them counts.
local full = { role = "assistant", content = "The first half and the second." }
local said = history.messages(after(ask("1", "Tell me."), answer("1", full), cancel("1")), "c")
assert(roles(said) == "system user assistant" and said[3].content == full.content)
said = history.messages(after(ask("1", "Tell me."), cancel("1"), answer("1", full), ask("2", "Go on.")), "c")
assert(roles(said) == "system user assistant user" and said[3].content == "The first ha")

-- A service refuses arguments that aren't an object, so they are put into one.
local call = { id = "a", name = "read_file", arguments = "{ path = " }
said = history.messages(after(ask("1", "Read."), answer("1", { role = "assistant", content = "",
  tool_calls = { call } })), "c")
assert(said[3].tool_calls[1].arguments.not_a_json_object == "{ path = ")

-- Nobody goes on with a closed conversation, and one that nobody opened isn't known.
local gone, problem = history.messages(after({ kind = conversation.closed.kind, conversation_id = "c" }), "c")
assert(not gone and problem.code == "conversation_not_found")
assert(not history.messages(after(), "another"))
