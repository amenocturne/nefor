-- What a provider is asked to compact: the conversation as it was when it accepted
-- the compaction. The provider reads the same rows as everybody, in the same order,
-- so its own copy is just that.
local T = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua")
local json, eq = nefor.json, T.eq
local said = {}
nefor.engine = { now = function() return "t" end, send = function(payload) said[#said + 1] = json.decode(payload).body end }

local asked = {}
local actor = require("libs.compositors.provider").new("p", function()
  return { compact = function(_, request, on_event)
    asked[#asked + 1] = { request = request, on_event = on_event }
    return { cancel = function() end }
  end }
end, { conversations = require("libs.provider-history").new() })
local function record(event)
  actor.receive_msg(T.row({ kind = "conversation.fact.recorded", event = event }, "conversation-manager"))
end
local function texts(messages)
  local out = {}
  for i, message in ipairs(messages) do out[i] = message.content end
  return out
end

local chat = T.chat("c", nil, record)
chat.message("prefix", "user", "prefix")
local first = chat.compact("first", 1)
eq(texts(asked[1].request.messages), { "prefix" })
eq(asked[1].request.shortened, nil)
chat.add("context_compaction_completed", chat.compacted(first))

-- The second one, while an answer is still coming.
chat.add("message_started", { message_id = "late", role = "assistant" })
chat.add("content_chunk_appended", { message_id = "late", chunk = { kind = "text", data = "late" } })
chat.message("tail", "user", "tail")
local options = json.decode '{"service_tier":"fast","opaque":{"empty":[]}}'
chat.compact("second", 2, { provider_options = options })
chat.add("message_completed", { message_id = "late" })
chat.message("newer", "user", "newer")
eq(#asked, 2)
local request = asked[2].request
eq({ request.model, request.conversation, request.options, texts(request.messages) }, { "m", "c", options, { "prefix", "tail" } })
eq({ request.shortened.checkpoint.artifact.data, texts(request.shortened.messages) }, { "first", { "tail" } })

local checkpoint = { provider = "p", model = "m", format = "f", artifact = { data = "second" } }
asked[2].on_event { kind = "completed", checkpoint = checkpoint }
eq({ #said, said[1].kind, said[1].request_id, said[1].checkpoint },
  { 1, "conversation.context.compact.complete", "second", checkpoint })
said[1].kind = nil
chat.add("context_compaction_completed", said[1])
eq(chat.context().compaction.request_id, "second")

-- When its copy has missed something, it says so instead.
actor.receive_msg(T.row({ kind = "conversation.fact.recorded", event = { kind = "context_compaction_requested", sequence = 9,
  event_id = "gap", conversation_id = "unknown", request_id = "third", provider = "p", model = "m" } }, "conversation-manager"))
eq({ #asked, said[2].kind, said[2].request_id, said[2].error.code },
  { 2, "conversation.context.compact.failed", "third", "noncontiguous_sequence" })
