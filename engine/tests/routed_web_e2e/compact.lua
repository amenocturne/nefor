package.path = table.concat({
  ROOT .. "/lua/?.lua", ROOT .. "/lua/?/init.lua",
  ROOT .. "/plugins/openai-provider/lua/?/init.lua",
  ROOT .. "/plugins/chatgpt-provider/lua/?/init.lua",
  package.path,
}, ";")

local ncp, actor = require("core.ncp"), require("core.actor")
function dispatch(current_log) ncp.dispatch(current_log) end
function invoke_from_plugin(source, payload) ncp.invoke_from_plugin(source, payload) end
actor.install()

local parity = dofile(ROOT .. "/tests/lua/conversation-manager/compaction_parity_fixture.lua")
local emit = require("core.envelope").emit_as
local local_history, record
if LOCAL_HISTORY then
  local_history = dofile(ROOT .. "/engine/tests/provider_history_witness/ordered-history.lua").new()
  nefor.bus.on_fold(local_history.observe)
  local session_id = "compaction-parity"
  emit("sessions", nil, { kind = "sessions.session_start", session_id = session_id, producer_id = "native-loopback" })
  record = function(event)
    emit("conversation-manager", nil, { kind = "conversation.fact.recorded",
      session_id = session_id, duplicate = false, event = event })
  end
end
local case = parity.new(COMPATIBLE, { service_tier = "fast" }, record)
local provider = parity.provider
local adapter = require("chatgpt-provider")
local comparator = adapter.translator(provider, {})
local spec = require("libs.compositors.provider").spawn_spec(provider, {
  PROVIDER_BINARY, "--name", provider, "--base-url", ENDPOINT,
}, {
  selected_provider = function() return provider end,
  translator = adapter.translator,
  tool_gate = "unused-gate",
  static_token = "synthetic-test-token",
  conversations = local_history or case.reader,
})

local function finish(code, reason)
  io.stderr:write(reason, "\n")
  nefor.engine.shutdown { code = code, reason = reason, grace_ms = 1000 }
end

local baseline_chat
local from_plugin = spec.from_plugin
spec.from_plugin = function(envs)
  from_plugin(envs)
  for _, env in ipairs(envs) do
    local body = env.body
    if type(body) == "table" and baseline_chat ~= nil and body.chat_id == baseline_chat then
      if body.kind == comparator.kinds.chat_compaction_commit then
        baseline_chat = nil
        -- Hold the real acceptance delta until after more facts have been recorded.
        -- The compositor must resolve its historical sequence, not the new live head.
        case.add_late_facts()
        nefor.engine.send(nefor.json.encode({
          type = "event", from = "conversation-manager", ts = nefor.engine.now(), body = case.delta,
        }))
      elseif body.kind == comparator.kinds.chat_error or body.kind == comparator.kinds.turn_error then
        finish(1, "acceptance baseline: " .. nefor.json.encode(body))
      end
    end
  end
end
actor.spawn(spec)

local started = false
actor.spawn {
  name = "compaction-parity-driver",
  receive_msg = function(entry)
    local env = nefor.json.decode(entry.payload)
    local body = env.body
    if type(body) ~= "table" then return end
    if not started and body.kind == "chat.auth.status" and body.provider == provider and body.state == "connected" then
      started = true
      -- Only the temporary native chat identity changes, not the conversation or its input.
      case.baseline.request.request_id = case.event.request_id .. ":baseline"
      baseline_chat = parity.deliver_baseline(comparator, case.baseline)
    elseif body.request_id == case.event.request_id then
      if body.kind == "conversation.context.compact.complete" then
        finish(0, "both native compactions completed")
      elseif body.kind == "conversation.context.compact.failed" then
        finish(1, "reconstruction: " .. nefor.json.encode(body))
      end
    end
  end,
}
