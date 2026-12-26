-- A conversation is compacted and goes on, with the real program behind the provider.
package.path = table.concat({
  ROOT .. "/examples/nefor-agent/?.lua",
  ROOT .. "/lua/?.lua", ROOT .. "/lua/?/init.lua",
  ROOT .. "/plugins/chatgpt/lua/?/init.lua",
  package.path,
}, ";")

local actor = require("core.actor")
local conversation = require("nefor.conversation_protocol")
local emit = require("core.envelope").emit_as
local protocol = require("nefor.provider_protocol")

local function finish(code, reason)
  io.stderr:write(reason, "\n")
  nefor.engine.exit(code)
end

-- The conversation has a checkpoint already when the session opens.
local function saved()
  local format = COMPATIBLE and "chatgpt.responses.compaction.v1" or "opaque.other.v1"
  local bodies = {
    conversation.opened { conversation_id = "c", run_id = "lead", principal = "lead", system = "You are the lead." },
    conversation.added { conversation_id = "c", messages = { { role = "user", content = "prefix" },
      { role = "system", content = "Project skills for /project: probe." } } },
    protocol.compact { conversation_id = "c", request_id = "seed", provider = "p", model = "m" },
    protocol.event { conversation_id = "c", request_id = "seed", provider = "p", event = "compacted", checkpoint = {
      provider = "p", model = "m", format = format,
      artifact = { items = { { type = "compaction", encrypted_content = "seed artifact" } } } } },
  }
  local rows = {}
  for i, body in ipairs(bodies) do
    rows[i] = { origin = "step", payload = nefor.json.encode { type = "event", from = "saved", ts = "then", body = body } }
  end
  return rows
end

actor.install(saved())
actor.spawn(require("runtime.provider_actor").new("p", function(hooks)
  return require("chatgpt").start {
    name = "p", base_url = ENDPOINT, program = PROVIDER_BINARY, token = "synthetic-test-token",
    on_ready = hooks.on_ready, on_account = hooks.on_account, on_limits = hooks.on_limits,
  }
end, {}))

local function say(body) emit("conversation", nil, body) end
local OPTIONS = { service_tier = "fast" }

local function add(role, text)
  say(conversation.added { conversation_id = "c", messages = { { role = role, content = text } } })
end

local function compact()
  add("user", "accepted \"tail\"\\\r\n\t雪 ")
  say(protocol.compact { conversation_id = "c", request_id = "target", provider = "p", model = "m",
    provider_options = OPTIONS })
  -- By the time the provider asks, the conversation has gone on.
  add("assistant", "new tail")
end

local function generate(id, messages)
  say(protocol.generate { request_id = id, provider = "p", model = "m", conversation_id = "c",
    messages = nefor.json.mark_array(messages), approval_policy = "Default", provider_options = OPTIONS })
end

-- What comes after the end of each request.
local after = {
  target = function() generate("after-checkpoint", {}) end,
  ["after-checkpoint"] = function()
    -- The first three messages stay, and the answer was the sixth.
    say(conversation.rewound { conversation_id = "c", length = 6, keep = 3 })
    generate("after-rewind", { { role = "user", content = "replacement branch" } })
  end,
  ["after-rewind"] = function() finish(0, "the compaction and both requests after it completed") end,
}

local started = false
actor.spawn {
  name = "compaction-driver",
  receive_msg = function(entry)
    local body = nefor.json.decode(entry.payload).body
    if type(body) ~= "table" then return end
    if not started and body.kind == "chat.auth.status" and body.provider == "p" and body.state == "connected" then
      started = true
      compact()
    elseif body.kind == protocol.event.kind then
      if body.event == "failed" then finish(1, "provider request: " .. nefor.json.encode(body)) end
      if body.event == "completed" or body.event == "compacted" then after[body.request_id]() end
    end
  end,
}
