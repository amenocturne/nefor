-- A conversation is compacted and goes on, with the real program behind the provider.
package.path = table.concat({
  ROOT .. "/lua/?.lua", ROOT .. "/lua/?/init.lua",
  ROOT .. "/plugins/chatgpt/lua/?/init.lua",
  package.path,
}, ";")

local actor = require("core.actor")
actor.install()
local emit = require("core.envelope").emit_as
local T = dofile(ROOT .. "/tests/lua/conversation-manager/harness.lua")

local function finish(code, reason)
  io.stderr:write(reason, "\n")
  nefor.engine.exit(code)
end

local history = require("libs.provider-history").new()
actor.spawn(require("libs.compositors.provider").new("p", function(hooks)
  return require("chatgpt").start {
    name = "p", base_url = ENDPOINT, program = PROVIDER_BINARY, token = "synthetic-test-token",
    on_ready = hooks.on_ready, on_account = hooks.on_account, on_limits = hooks.on_limits,
  }
end, { conversations = history }))

-- The conversation has a checkpoint already when the session opens.
local opened = false
local chat = T.chat("c", nil, function(event)
  local recorded = { kind = "conversation.fact.recorded", session_id = "s", event = event }
  if opened then return emit("conversation-manager", nil, recorded) end
  history.observe(T.row(recorded, "conversation-manager"), true)
end)

local function compact()
  local format = COMPATIBLE and "chatgpt.responses.compaction.v1" or "opaque.other.v1"
  chat.message("prompt", "system", "You are the lead.")
  chat.message("prefix", "user", "prefix")
  chat.message("skills", "system", "Project skills for /project: probe.")
  chat.add("context_compaction_completed", chat.compacted(chat.compact("seed", 3), {
    provider = "p", model = "m", format = format,
    artifact = { items = { { type = "compaction", encrypted_content = "seed artifact" } } } }))
  opened = true
  chat.add("message_started", { message_id = "late", role = "assistant" })
  chat.add("content_chunk_appended", { message_id = "late", chunk = { kind = "text", data = "late close" } })
  chat.message("tail", "user", "accepted \"tail\"\\\r\n\t雪 ")
  chat.compact("target", 4, { provider_options = { service_tier = "fast" } })
  -- By the time the provider asks, the conversation has gone on.
  chat.add("message_completed", { message_id = "late" })
  chat.message("new tail", "assistant", "new tail")
end

local function generate(id)
  -- On the bus right behind the facts it is about.
  emit("conversation-manager", nil, { kind = "conversation.provider.invoke", request_id = id, provider = "p", model = "m",
    conversation_id = "c", watermark = chat.state().last_sequence, approval_policy = "Default",
    provider_options = { service_tier = "fast" } })
end

local started = false
actor.spawn {
  name = "compaction-driver",
  receive_msg = function(entry)
    local body = nefor.json.decode(entry.payload).body
    if type(body) ~= "table" then return end
    if not started and body.kind == "chat.auth.status" and body.provider == "p" and body.state == "connected" then
      started = true
      compact()
    elseif body.kind == "conversation.context.compact.complete" and body.request_id == "target" then
      body.kind = nil
      chat.add("context_compaction_completed", body)
      generate("after-checkpoint")
    elseif body.kind == "conversation.context.compact.failed" and body.request_id == "target" then
      finish(1, "compaction: " .. nefor.json.encode(body))
    elseif body.kind == "conversation.provider.event" then
      if body.event == "failed" or body.event == "error" then
        finish(1, "provider request: " .. nefor.json.encode(body))
      elseif body.event == "completed" and body.request_id == "after-checkpoint" then
        chat.rewind("tail")
        chat.message("branch", "user", "replacement branch")
        generate("after-rewind")
      elseif body.event == "completed" and body.request_id == "after-rewind" then
        finish(0, "the compaction and both requests after it completed")
      end
    end
  end,
}
