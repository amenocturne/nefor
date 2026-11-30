local service = require("libs.conversation-manager.service").new()
local actor = require("libs.conversation-manager.runtime").build({ service = service })
local writer = service:writer()
local json = nefor.json

-- Seed canonical facts directly so the bus log contains only query replies.
local function append(id, fact)
  fact.conversation_id = id
  fact.event_id = id .. ":" .. fact.kind .. ":" .. (fact.message_id or "")
  local conversation, err = writer:append(fact)
  assert(conversation, err and err.code)
end

local function add_message(id, message_id, text)
  append(id, { kind = "message_started", message_id = message_id, role = "user" })
  append(id, { kind = "content_chunk_appended", message_id = message_id, chunk = { kind = "text", data = text } })
  append(id, { kind = "message_completed", message_id = message_id })
end

local function query(kind, request_id, id)
  actor.receive_msg({ origin = "test", payload = json.encode({ type = "event", from = "test", ts = "t",
    body = { kind = kind, request_id = request_id, conversation_id = id } }) })
end

for _, id in ipairs({ "small", "first", "second" }) do
  append(id, { kind = "created", provenance = { session = "query-admission", purpose = "lead" } })
end
add_message("small", "brief", "still available")
query("conversation.list.request", "list-fits")

-- The full projection repeats text; each of these GETs fits alone, but their LIST does not.
local text = string.rep("x", 3 * 1024 * 1024)
add_message("first", "long", text)
add_message("second", "long", text)
query("conversation.get.request", "get-first-fits", "first")
query("conversation.get.request", "get-second-fits", "second")
query("conversation.list.request", "list-too-large")
query("conversation.get.request", "after-list", "small")

add_message("first", "another-long", text)
query("conversation.get.request", "get-too-large", "first")
query("conversation.get.request", "after-get", "small")
