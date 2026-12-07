local actor = require("core.actor")
local envelope = require("core.envelope")
local mib = 1024 * 1024
local M = {}

-- Compare the real metadata frame to the former single-copy frozen input.
function M.observe(reader, payload, send)
  local env = nefor.json.decode(payload)
  local b = env.body
  local label, old_bytes
  if b.kind == "conversation.context.snapshot" and b.request_id:match("^conversation%-context%-") then
    assert(b.context.messages == nil and b.context.tail_messages == nil)
    label = b.context.compaction and "history_after_commit" or "history_before_compaction"
  elseif b.kind == "conversation.projection.delta" then
    local c = b.change
    if c.kind == "context_compaction_pending" then
      label = "pending"
      local op = assert(c.compaction)
      assert(c.input == nil and c.context == nil)
      local context = reader:context(b.conversation_id, { history_cutoff = op.history_cutoff,
        provider = op.provider, model = op.model, view = "history" })
      assert(not context.compaction and #context.messages == op.history_cutoff)
      context.watermark = op.context_watermark
      context.pending_compaction = nil
      local request = {}
      for _, field in ipairs({ "request_id", "conversation_id", "epoch_id", "history_id", "context_watermark",
          "history_cutoff", "provider", "model", "provider_options", "trigger", "tool_call_id" }) do
        request[field] = op[field]
      end
      c.input = { request = request, context = context }
      old_bytes = #nefor.json.encode(env) + 1
    elseif c.kind == "context_compaction_completed" then
      label = "completed"
    end
  end
  if label then
    local f = assert(io.open(DIR .. "/frames.jsonl", "a"))
    f:write(nefor.json.encode { label = label, wire_bytes = #payload + 1, old_wire_bytes = old_bytes }, "\n")
    f:close()
  end
  return send(payload)
end

function M.start(reader, resumed_sessions, resume_id)
  local example = ROOT .. "/examples/nefor-agent"
  local sessions = resumed_sessions or assert(require("libs.sessions").new { root = DIR .. "/sessions" })
  local loop = assert(require("libs.agentic-loop").new {
    read_imported = resumed_sessions ~= nil, resume_id = resume_id,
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
      source_dir = example, entry = "agentic-loop/lead.mag",
      module_roots = { ROOT .. "/mag/lib", example .. "/mag/lib" },
    },
  })
  loop.install()
  actor.spawn(loop)
  actor.spawn(sessions)

  local function emit(body) envelope.emit_as("test-driver", nil, body) end
  local function submit(id) emit { kind = "chat.input.submit", submission_id = id, text = id } end
  local conversation_id, session_id, pending, committed, continued, compact_request
  local restart_case = CASE:match("^resume%-")
  local oversized = CASE == "resume-oversized"
  local resuming = os.getenv("COMPACTION_TEST_PHASE") == "resume"
  local function seed(prefix, count, bytes)
    local function append(event_id, kind, fact)
      fact.event_id, fact.kind, fact.conversation_id = prefix .. "/" .. event_id, kind, conversation_id
      emit { kind = "conversation.fact.append", fact = fact }
    end
    append("turn", "turn_started", { turn_id = prefix .. "-turn", run_id = prefix .. "-run" })
    for i = 1, count do
      local id = prefix .. "-message-" .. i
      append(id, "message_started", { turn_id = prefix .. "-turn", message_id = id, role = "user" })
      append(id .. "/text", "content_chunk_appended", {
        message_id = id, chunk = { kind = "text", data = string.rep(tostring(i), bytes) },
      })
      append(id .. "/done", "message_completed", { message_id = id })
    end
    append("done", "turn_completed", { turn_id = prefix .. "-turn", run_id = prefix .. "-run" })
  end

  local function finish(result)
    local f = assert(io.open(DIR .. "/result.json", "w"))
    f:write(nefor.json.encode(result)); f:close()
    nefor.engine.shutdown { code = 0, reason = "large session fixture complete", grace_ms = 1000 }
  end

  if resuming then
    local f = assert(io.open(DIR .. "/result.json", "r"))
    local saved = nefor.json.decode(f:read("*a")); f:close()
    local started, diagnostic = false, nil
    actor.spawn { name = "resume-driver", receive_msg = function(entry)
      local e = nefor.json.decode(entry.payload)
      local b = e.body
      if b.kind == "chat.error.append" and not started then
        nefor.log.error("Resume before prompt: " .. b.title .. ": " .. b.message)
        nefor.engine.shutdown { code = 1, reason = "unexpected resume diagnostic", grace_ms = 1000 }
      elseif b.kind == "chat.error.append" then
        diagnostic = b.message
      elseif b.kind == "agentic_loop.ready" and not started then
        assert(b.session_id == saved.session_id and b.conversation_id == saved.conversation_id)
        local witness = assert(io.open(DIR .. "/native.jsonl", "r"))
        local requests = 0
        for line in witness:lines() do
          if nefor.json.decode(line).kind == "request" then requests = requests + 1 end
        end
        witness:close()
        assert(requests == 1, "no new provider request before resume readiness")
        started = true
        submit("continued")
      elseif b.kind == "agentic_loop.request_completed" and b.request_id == "continued" then
        assert(started)
        if oversized then
          assert(b.status == "error", nefor.json.encode(b))
          assert(diagnostic == b.error.message and diagnostic:find("start a new session", 1, true), diagnostic)
          finish { diagnostic = diagnostic }
        else
          assert(b.status == "success" and diagnostic == nil, nefor.json.encode(b))
          finish { answer = b.answer }
        end
      end
    end }
    return
  end

  local refresh_id
  actor.spawn { name = "large-session-driver", receive_msg = function(entry)
    local message = nefor.json.decode(entry.payload)
    local b = message.body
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
        assert(c.input == nil and c.context == nil)
        local op = assert(c.compaction)
        assert(op.request_id == c.request_id and op.conversation_id == conversation_id
          and op.status == "pending" and op.provider == "gpt" and op.model == "gpt-test"
          and op.trigger == "manual" and op.history_cutoff > 0 and op.history_id ~= nil
          and op.epoch_id and op.context_watermark < b.sequence)
        pending = c.request_id
      elseif c.kind == "context_compaction_completed" then
        assert(not committed and b.conversation_id == conversation_id and c.request_id == pending and not c.context)
        committed = c.request_id
      end
    elseif b.kind == "conversation.context.request" and committed and not refresh_id
        and b.request_id:match("^conversation%-context%-") then
      assert(b.view == "model" and b.conversation_id == conversation_id)
      refresh_id = b.request_id
    elseif b.kind == "conversation.context.snapshot" and refresh_id and b.request_id == refresh_id then
      assert(b.found and b.conversation_id == conversation_id and b.context.compaction.request_id == committed)
      if restart_case then seed("tail", oversized and 17 or 5, 1024 * 1024) else submit("continued") end
    elseif b.kind == "conversation.fact.recorded" and b.event.conversation_id == conversation_id then
      session_id = session_id or assert(b.session_id)
      assert(b.session_id == session_id)
      if b.event.event_id == "seed/done" then
        emit { kind = "chat.compaction.request", trigger = "manual" }
      elseif b.event.event_id == "tail/done" then
        finish { session_id = session_id, conversation_id = conversation_id }
      elseif committed and b.event.kind == "turn_completed" then
        continued = b.event.turn_id
      end
    elseif b.kind == "chat.compaction.commit" and message.from == "engine"
        and entry.origin == "step" and entry.target == "nefor-tui" and not entry.historical then
      -- Actor handlers catch Lua errors. Fail the actual process, not only
      -- this callback, if the retired engine receipt becomes live again.
      nefor.engine.shutdown { code = 1, reason = "duplicate loop compaction success receipt", grace_ms = 1000 }
    elseif b.kind == "agentic_loop.request_completed" then
      assert(b.status == "success" and b.answer == "mock answer", nefor.json.encode(b))
      if b.request_id == "initial" then
        seed("seed", 5, mib)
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
