package.path = table.concat({
  ROOT .. "/lua/?.lua", ROOT .. "/lua/?/init.lua",
  ROOT .. "/plugins/chatgpt/lua/?/init.lua",
  package.path,
}, ";")

local actor = require("core.actor")
actor.install()

local parity = dofile(ROOT .. "/tests/lua/conversation-manager/compaction_parity_fixture.lua")
local emit = require("core.envelope").emit_as
local local_history, record
if LOCAL_HISTORY then
  local_history = require("libs.provider-history").new()
  local session_id = "compaction-parity"
  emit("sessions", nil, { kind = "sessions.session_start", session_id = session_id, producer_id = "native-loopback" })
  record = function(event)
    emit("conversation-manager", nil, { kind = "conversation.fact.recorded",
      session_id = session_id, duplicate = false, event = event })
  end
end
local case = parity.new(COMPATIBLE, { service_tier = "fast" }, record)
local provider = parity.provider

local function finish(code, reason)
  io.stderr:write(reason, "\n")
  nefor.engine.exit(code)
end

-- What the provider's own copy of the conversation says must be what the shared one says.
local function checked(client)
  local equal, stream = require("libs.conversation-manager").domain.equal, client.stream
  function client:stream(request, on_event)
    local stock = assert(case.reader:context(request.conversation))
    assert(equal(request.messages, stock.messages), "messages differ from stock")
    assert(equal(request.shortened, { checkpoint = stock.compaction.checkpoint, messages = stock.tail_messages }),
      "the shortened conversation differs from stock")
    return stream(self, request, on_event)
  end
  return client
end

local client
actor.spawn(require("libs.compositors.provider").new(provider, function(hooks)
  client = require("chatgpt").start {
    name = provider, base_url = ENDPOINT, program = PROVIDER_BINARY, token = "synthetic-test-token",
    on_ready = hooks.on_ready, on_account = hooks.on_account, on_limits = hooks.on_limits,
  }
  return LOCAL_HISTORY and checked(client) or client
end, { conversations = local_history or case.reader }))

local function baseline()
  client:compact(parity.request(case.baseline), function(event)
    if event.kind ~= "completed" then return finish(1, "acceptance baseline: " .. nefor.json.encode(event)) end
    -- Delay acceptance until the live head advances to test whether the actor reads the
    -- original sequence.
    case.add_late_facts()
    emit("conversation-manager", nil, case.accepted)
  end)
end

local started = false
local function generate(id)
  -- Deliberately append the invocation in the same pass as its source facts.
  -- The provider must fold that prefix itself, before facing a later row.
  local current = case.live()
  emit("conversation-manager", nil, { kind = "conversation.provider.invoke", request_id = id,
    provider = provider, model = parity.model, conversation_id = case.id, watermark = current.watermark,
    approval_policy = "Default", provider_options = { service_tier = "fast" } })
end

actor.spawn {
  name = "compaction-parity-driver",
  receive_msg = function(entry)
    local env = nefor.json.decode(entry.payload)
    local body = env.body
    if type(body) ~= "table" then return end
    if not started and body.kind == "chat.auth.status" and body.provider == provider and body.state == "connected" then
      started = true
      baseline()
    elseif body.request_id == case.event.request_id then
      if body.kind == "conversation.context.compact.complete" then
        if LOCAL_HISTORY then
          case.fact("context_compaction_completed", body)
          generate("after-checkpoint")
        else
          finish(0, "both native compactions completed")
        end
      elseif body.kind == "conversation.context.compact.failed" then
        finish(1, "reconstruction: " .. nefor.json.encode(body))
      end
    elseif body.kind == "conversation.provider.event.reported" then
      if body.event == "failed" or body.event == "error" then
        finish(1, "fresh provider request error: " .. nefor.json.encode(body))
      elseif body.event == "completed" and body.request_id == "after-checkpoint" then
        case.replace_branch()
        generate("after-rewind")
      elseif body.event == "completed" and body.request_id == "after-rewind" then
        finish(0, "both compactions and follow-up requests completed")
      end
    end
  end,
}
