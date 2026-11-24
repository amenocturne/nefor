local actor = require("core.actor")
local envelope = require("core.envelope")
local starter = ROOT .. "/examples/nefor-agent"
local sessions = assert(require("libs.sessions").new { root = DIR .. "/sessions" })
local loop = assert(require("libs.agentic-loop").new {
  current_session_id = sessions.current_id, sessions_root = DIR .. "/sessions",
  cancel_workflow_request = function() end, tool_gate = "tool-gate",
  login_message = "Sign in to the configured provider before retrying.",
  provider = "gpt", model = "gpt-test", system = "Synthetic lead",
  resolve_model_snapshot = function()
    local profile = { provider = "gpt", model = "gpt-test", compaction_policy = { kind = "Disabled" } }
    return { provider = profile.provider, model = profile.model, compaction_policy = profile.compaction_policy,
      profiles = { current = profile } }
  end,
  lead_program = {
    source_dir = starter, entry = "agentic-loop/lead-turn.mag",
    module_roots = { ROOT .. "/mag/lib", starter .. "/mag/lib" },
  },
})
loop.install()
actor.spawn(loop)
actor.spawn(sessions)

local conversation_id, model_query, rejection, visible_error, failed_turn, model_run_id
local function emit(body) envelope.emit_as("test-driver", nil, body) end
local function submit(id) emit { kind = "chat.input.submit", submission_id = id, text = id } end
local function seed()
  local function append(event_id, kind, fields)
    fields.event_id = "seed/" .. event_id
    fields.kind, fields.conversation_id = kind, conversation_id
    emit { kind = "conversation.fact.append", fact = fields }
  end
  append("turn", "turn_started", { turn_id = "seed-turn", run_id = "seed-run" })
  -- One history copy fits below the cap; the original snapshot includes two.
  for i = 1, 3 do
    local id = "seed-" .. i
    append(id, "message_started", { turn_id = "seed-turn", message_id = id, role = "user" })
    append(id .. "/text", "content_chunk_appended", {
      message_id = id, chunk = { kind = "text", data = string.rep("x", 1024 * 1024) },
    })
    append(id .. "/done", "message_completed", { message_id = id })
  end
  append("done", "turn_completed", { turn_id = "seed-turn", run_id = "seed-run" })
end

actor.spawn { name = "oversized-driver", receive_msg = function(entry)
  local b = nefor.json.decode(entry.payload).body
  if b.kind == "mag.hello" then
    submit("initial")
  elseif b.kind == "conversation.projection.delta" and b.change.kind == "conversation_created" then
    conversation_id = b.conversation_id
  elseif b.kind == "conversation.fact.recorded" and b.event.event_id == "seed/done" then
    submit("oversized")
  elseif b.kind == "conversation.context.request" and b.view == "model" then
    model_query = b.request_id
  elseif b.kind == "conversation.query.rejected" and b.code == "conversation_context_too_large" then
    rejection = b
  elseif b.kind == "conversation.fact.recorded" and b.event.kind == "turn_failed" then
    failed_turn = b.event
  elseif b.kind == "mag.run_result" and rejection and not model_run_id then
    model_run_id = b.run_id
  elseif b.kind == "chat.error.append" then
    visible_error = b.message
  elseif b.kind == "agentic_loop.request_completed" then
    if b.request_id == "initial" then
      assert(b.status == "success", nefor.json.encode(b))
      seed()
    elseif b.request_id == "oversized" then
      assert(b.status == "error" and rejection and visible_error and failed_turn, nefor.json.encode(b))
      assert(rejection.request_id == model_query and rejection.conversation_id == conversation_id)
      assert(b.error.code == rejection.code and failed_turn.detail.error.code == rejection.code)
      assert(failed_turn.conversation_id == conversation_id and failed_turn.run_id == model_run_id)
      assert(visible_error == rejection.message and visible_error:find("/compact", 1, true)
        and visible_error:find("new session", 1, true))
      assert(b.error.message == visible_error)
      emit { kind = "chat.compaction.request", trigger = "manual" }
    elseif b.request_id == "continued" then
      assert(b.status == "success" and b.answer == "mock answer", nefor.json.encode(b))
      local f = assert(io.open(DIR .. "/result.json", "w"))
      f:write(nefor.json.encode(b))
      f:close()
      nefor.engine.shutdown { code = 0, reason = "oversized context acceptance complete", grace_ms = 1000 }
    end
  elseif b.kind == "chat.compaction.commit" then
    submit("continued")
  end
end }
sessions.init()
