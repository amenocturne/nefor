local actor = require("core.actor")
local envelope = require("core.envelope")
local message_bytes = 4096
local M = {}

-- Record which frames of the compaction flow were published.
function M.observe(payload, send)
  local env = nefor.json.decode(payload)
  local b = env.body
  local label
  if b.kind == "conversation.context.snapshot" and b.request_id:match("^conversation%-context%-") then
    assert(b.context.messages == nil and b.context.short_messages == nil)
    label = "history_before_compaction"
  elseif b.kind == "conversation.fact.recorded" then
    if b.event.kind == "context_compaction_requested" then label = "pending"
    elseif b.event.kind == "context_compaction_completed" then label = "completed" end
  end
  if label then
    local f = assert(io.open(DIR .. "/frames.jsonl", "a"))
    f:write(nefor.json.encode { label = label }, "\n")
    f:close()
  end
  return send(payload)
end

function M.start(reader, resumed_sessions, opening, saved_session_id)
  local example = ROOT .. "/examples/nefor-agent"
  local sessions = resumed_sessions or assert(require("libs.sessions").new { root = DIR .. "/sessions" })
  local loop = assert(require("libs.agentic-loop").new {
    saved_session = saved_session_id,
    current_session_id = sessions.current_id, sessions_root = DIR .. "/sessions",
    login_message = "Sign in to the configured provider before retrying.",
    provider = "gpt", model = "gpt-test", system = "Synthetic lead",
    resolve_model_snapshot = function()
      local profile = { provider = "gpt", model = "gpt-test", compaction_policy = { kind = "Disabled" } }
      return { provider = profile.provider, model = profile.model, compaction_policy = profile.compaction_policy,
        profiles = { current = profile } }
    end,
    lead_program = {
      source_dir = example, entry = "mag/lead.mag",
      module_roots = { MAG .. "/lib", ROOT .. "/mag/lib", example .. "/mag/lib" },
    },
  })
  actor.spawn(loop)
  actor.spawn(sessions)

  local function emit(body) envelope.emit_as("test-driver", nil, body) end
  local function submit(id) emit { kind = "chat.input.submit", submission_id = id, text = id } end
  local conversation_id, session_id, pending, committed, continued, compact_request
  local restart_case = CASE:match("^resume%-")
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
    nefor.engine.exit(0)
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
        io.stderr:write(tostring("unexpected resume diagnostic") .. "\n"); nefor.engine.exit(1)
      elseif b.kind == "chat.error.append" then
        diagnostic = b.message
      elseif b.kind == "conversation.context.snapshot" and not started then
        -- The lead learns here which conversation goes on. It comes before us
        -- on the bus, so it has read this.
        assert(loop.is_ready() and b.conversation_id == saved.conversation_id
          and sessions.current_id() == saved.session_id)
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
        assert(b.status == "success" and diagnostic == nil, nefor.json.encode(b))
        finish { answer = b.answer }
      end
    end }
    opening.activate()
    return
  end

  actor.spawn { name = "seeded-session-driver", receive_msg = function(entry)
    local message = nefor.json.decode(entry.payload)
    local b = message.body
    if b.kind == "fixture.ready" then
      submit("initial")
    elseif b.kind == "conversation.context.compact.request" then
      assert(b.trigger == "manual" and b.conversation_id == conversation_id)
      compact_request = b.request_id
    elseif b.kind == "conversation.fact.recorded" then
      local fact = b.event
      if fact.kind == "created" then
        assert(not conversation_id, "unexpected new conversation")
        conversation_id = fact.conversation_id
      end
      assert(fact.conversation_id == conversation_id)
      session_id = session_id or assert(b.session_id)
      assert(b.session_id == session_id)
      if fact.kind == "context_compaction_requested" then
        assert(fact.request_id == compact_request and fact.provider == "gpt" and fact.model == "gpt-test"
          and fact.trigger == "manual" and fact.history_cutoff > 0 and fact.history_id ~= nil
          and fact.epoch_id and fact.context_watermark < fact.sequence)
        pending = fact.request_id
      elseif fact.kind == "context_compaction_completed" then
        assert(not committed and fact.request_id == pending)
        committed = fact.request_id
        if restart_case then seed("tail", 5, message_bytes) else submit("continued") end
      elseif fact.event_id == "seed/done" then
        emit { kind = "chat.compaction.request", trigger = "manual" }
      elseif fact.event_id == "tail/done" then
        finish { session_id = session_id, conversation_id = conversation_id }
      elseif committed and fact.kind == "turn_completed" then
        continued = fact.turn_id
      end
    elseif b.kind == "chat.compaction.commit" and message.from == "agentic-loop"
        and entry.origin == "step" and entry.target == "nefor-tui" then
      -- Actor handlers catch Lua errors. Fail the actual process, not only
      -- this callback, if the retired engine receipt becomes live again.
      io.stderr:write(tostring("duplicate loop compaction success receipt") .. "\n"); nefor.engine.exit(1)
    elseif b.kind == "agentic_loop.request_completed" then
      assert(b.status == "success" and b.answer == "mock answer", nefor.json.encode(b))
      if b.request_id == "initial" then
        seed("seed", 5, message_bytes)
      elseif b.request_id == "continued" then
        local context = assert(reader:context(conversation_id))
        assert(continued and committed and context.compaction.request_id == committed)
        assert(not context.pending_compaction and context.compaction.history_cutoff < context.history_length)
        local f = assert(io.open(DIR .. "/result.json", "w"))
        f:write(nefor.json.encode { conversation_id = conversation_id, session_id = session_id,
          compaction_id = committed, continued_turn = continued })
        f:close()
        nefor.engine.exit(0)
      end
    end
  end }
  sessions.init()
end

return M
