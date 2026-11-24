local actor = require("core.actor")
local envelope = require("core.envelope")
local seed_bytes = 576 * 1024
local M = {}

-- Measures each frame against its pre-trim shape, then publishes it through
-- the manager's own send path (`send` or `try_send`).
function M.observe(reader, payload, send)
  local env = nefor.json.decode(payload)
  local b = env.body
  local label
  if b.kind == "conversation.context.snapshot" and b.context then
    if b.request_id:match("^conversation%-context%-") then
      label = b.context.compaction and "history_after_commit" or "history_before_compaction"
    end
  elseif b.kind == "conversation.projection.delta" then
    local c = b.change
    if c.kind == "context_compaction_pending" then
      label = "pending"
      -- Restore the exact pre-trim Lua shape, then serialize the whole envelope.
      -- At this frozen cutoff no checkpoint exists, so the old tail was the prefix.
      local context = c.input.context
      assert(not context.compaction)
      context.tail_messages = context.tail_messages or context.messages
      c.context = c.context or context
    elseif c.kind == "context_compaction_completed" then
      label = "completed"
      c.context = c.context or reader:context(b.conversation_id)
    end
  end
  if label then
    if b.kind == "conversation.context.snapshot" then
      local local_context = reader:context(b.conversation_id, { provider = "gpt", model = "gpt-test" })
      b.context.messages = b.context.messages or local_context.messages
      b.context.tail_messages = b.context.tail_messages or local_context.tail_messages
    end
    local old_bytes = #nefor.json.encode(env) + 1
    local f = assert(io.open(DIR .. "/frames.jsonl", "a"))
    f:write(nefor.json.encode { label = label, wire_bytes = #payload + 1, old_wire_bytes = old_bytes }, "\n")
    f:close()
  end
  return send(payload)
end

function M.start(reader)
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

  local function emit(body) envelope.emit_as("test-driver", nil, body) end
  local function submit(id) emit { kind = "chat.input.submit", submission_id = id, text = id } end
  local conversation_id, session_id, pending, committed, continued, compact_request
  local function seed()
    local function append(event_id, kind, fact)
      fact.event_id, fact.kind, fact.conversation_id = "seed/" .. event_id, kind, conversation_id
      emit { kind = "conversation.fact.append", fact = fact }
    end
    append("turn", "turn_started", { turn_id = "seed-turn", run_id = "seed-run" })
    for i = 1, 2 do
      local id = "synthetic-" .. i
      append(id, "message_started", { turn_id = "seed-turn", message_id = id, role = "user" })
      append(id .. "/text", "content_chunk_appended", {
        message_id = id, chunk = { kind = "text", data = string.rep(tostring(i), seed_bytes) },
      })
      append(id .. "/done", "message_completed", { message_id = id })
    end
    append("done", "turn_completed", { turn_id = "seed-turn", run_id = "seed-run" })
  end

  actor.spawn { name = "large-session-driver", receive_msg = function(entry)
    local b = nefor.json.decode(entry.payload).body
    if b.kind == "mag.hello" then
      submit("initial")
    elseif b.kind == "conversation.context.compact.request" then
      assert(b.trigger == "manual" and b.conversation_id == conversation_id)
      compact_request = b.request_id
    elseif b.kind == "conversation.projection.delta" then
      local c = b.change
      if c.kind == "conversation_created" then
        assert(not conversation_id, "unexpected new conversation")
        conversation_id = b.conversation_id
      elseif c.kind == "context_compaction_pending" then
        assert(b.conversation_id == conversation_id and c.request_id == compact_request)
        assert(not c.context and not c.input.context.tail_messages and not c.input.context.compaction)
        assert(c.input.context.history_length == #c.input.context.messages)
        pending = c.request_id
      elseif c.kind == "context_compaction_completed" then
        assert(b.conversation_id == conversation_id and c.request_id == pending and not c.context)
        committed = c.request_id
      end
    elseif b.kind == "conversation.fact.recorded" and b.event.conversation_id == conversation_id then
      session_id = session_id or assert(b.session_id)
      assert(b.session_id == session_id)
      if b.event.event_id == "seed/done" then
        emit { kind = "chat.compaction.request", trigger = "manual" }
      elseif committed and b.event.kind == "turn_completed" then
        continued = b.event.turn_id
      end
    elseif b.kind == "chat.compaction.commit" then
      assert(committed and b.request_id == committed)
      submit("continued")
    elseif b.kind == "agentic_loop.request_completed" then
      assert(b.status == "success" and b.answer == "mock answer", nefor.json.encode(b))
      if b.request_id == "initial" then
        seed()
      elseif b.request_id == "continued" then
        local context = assert(reader:context(conversation_id))
        assert(continued and committed and context.compaction.request_id == committed)
        assert(not context.pending_compaction and context.compaction.history_cutoff < context.history_length)
        local f = assert(io.open(DIR .. "/result.json", "w"))
        f:write(nefor.json.encode { conversation_id = conversation_id, session_id = session_id,
          compaction_id = committed, continued_turn = continued })
        f:close()
        nefor.engine.shutdown { code = 0, reason = "large session continued", grace_ms = 1000 }
      end
    end
  end }
  sessions.init()
end

return M
