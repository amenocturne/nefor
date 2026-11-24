local actor = require("core.actor")
local envelope = require("core.envelope")
local starter = ROOT .. "/examples/nefor-agent"
local model_case = CASE == "admission-model"
local delta_case = CASE == "admission-delta"
local terminal_case = CASE == "admission-terminal"
local facet_case = CASE == "admission-facet"
local recovery_case = CASE == "admission-recovery"
local delta_oversized = delta_case or facet_case
local cap_code = "conversation_context_too_large"

local function emit(body) envelope.emit_as("test-driver", nil, body) end
local function submit(id) emit { kind = "chat.input.submit", submission_id = id, text = id } end
local function compact() emit { kind = "chat.compaction.request", trigger = "manual" } end
local function check_advice(message)
  assert(message and message:find("/compact", 1, true) and message:find("new session", 1, true), message)
end

return function(reader)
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
  if terminal_case then
    -- Force the real fallback query while leaving MAG, the recorded facts and
    -- manager replies intact. Exercise it once on either side of the cap.
    local receive = loop.receive_msg
    loop.receive_msg = function(entry)
      local body = nefor.json.decode(entry.payload).body
      local change = body.kind == "conversation.projection.delta" and body.change
      if change and (change.kind == "turn_completed" or change.kind == "turn_failed") then return end
      receive(entry)
    end
  end
  actor.spawn(loop)
  actor.spawn(sessions)

  local conversation_id, visible_error, failed_turn, run_id, stage
  local query_kind, snapshots, rejections = {}, {}, {}
  local history_id, terminal_id, model_id, compaction_id, compaction_terminal, compaction_delta
  local mib = 1024 * 1024
  local function seed()
    local function append(event_id, kind, fields)
      fields.event_id = "seed/" .. event_id
      fields.kind, fields.conversation_id = kind, conversation_id
      emit { kind = "conversation.fact.append", fact = fields }
    end
    append("turn", "turn_started", { turn_id = "seed-turn", run_id = "seed-run" })
    -- A context has messages and tail_messages; the compaction delta has two
    -- contexts. Pick separate sizes to reject each at actual broker admission.
    local count = (model_case or terminal_case) and 3 or (delta_oversized and 2 or 1)
    local bytes = recovery_case and 1024 or (delta_oversized and 7 * mib / 8 or mib)
    for i = 1, count do
      local id = "seed-" .. i
      append(id, "message_started", { turn_id = "seed-turn", message_id = id, role = "user" })
      append(id .. "/text", "content_chunk_appended", {
        message_id = id, chunk = { kind = "text", data = string.rep("x", bytes) },
      })
      append(id .. "/done", "message_completed", { message_id = id })
    end
    append("done", "turn_completed", { turn_id = "seed-turn", run_id = "seed-run" })
  end

  local function finish()
    local f = assert(io.open(DIR .. "/result.json", "w"))
    f:write(nefor.json.encode { case = CASE }); f:close()
    nefor.engine.shutdown { code = 0, reason = "conversation admission fixture complete", grace_ms = 1000 }
  end
  local function assert_rejected(id)
    local rejection = assert(rejections[id], "missing correlated " .. tostring(query_kind[id]) .. " rejection")
    assert(not snapshots[id] and rejection.conversation_id == conversation_id)
    assert(rejection.code == cap_code)
    check_advice(rejection.message)
    return rejection.message
  end

  local broker, facet
  if facet_case then
    broker = dofile(ROOT .. "/plugins/mag/lua/mag-kernel/compaction-broker.lua").new {
      scope = "admission-facet", emit = emit, live = function() return true end,
      complete = function() end,
    }
    facet = broker.facet("test-owner")
  end

  actor.spawn { name = "admission-driver", receive_msg = function(entry)
    local message = nefor.json.decode(entry.payload)
    local b = message.body
    if broker and broker.event(message.from, b) then broker.pump() end
    if b.kind == "mag.hello" then
      submit("initial")
    elseif b.kind == "conversation.projection.delta" and b.change.kind == "conversation_created" then
      conversation_id = b.conversation_id
    elseif b.kind == "conversation.projection.delta" and b.change.kind == "context_compaction_pending" then
      assert(b.change.context and b.change.input.context and b.change.input.context.tail_messages)
      compaction_delta = b.change.request_id
    elseif b.kind == "conversation.fact.recorded" and b.event.event_id == "seed/done" then
      stage = "seeded"
      if facet_case then
        facet.read({ conversation_id = conversation_id, provider = "gpt", model = "gpt-test" }, function(outcome)
          assert(outcome.kind == "Ok")
          local context = outcome.value.context
          local operation
          operation = facet.request_compaction({ conversation_id = conversation_id, provider = "gpt", model = "gpt-test",
            history_id = context.history_id, epoch_id = context.policy_state.epoch_id,
            context_watermark = context.watermark, history_cutoff = context.history_length, trigger = "manual",
          }, function(result)
            assert(result.kind == "Error" and result.error.code == cap_code and not compaction_delta)
            check_advice(result.error.message)
            assert(operation.id == compaction_id and not reader:context(conversation_id).pending_compaction)
            finish()
          end)
        end)
      elseif delta_case or recovery_case then compact() else submit("oversized") end
    elseif b.kind == "conversation.context.request" then
      assert(not query_kind[b.request_id])
      if b.request_id:match("^conversation%-context%-") then
        history_id = b.request_id; query_kind[b.request_id] = "history"
      elseif b.request_id:match("^lead%-terminal%-") then
        terminal_id = b.request_id; query_kind[b.request_id] = "terminal"
      else
        model_id = b.request_id; query_kind[b.request_id] = "model"
      end
    elseif b.kind == "conversation.context.snapshot" then
      assert(b.context.messages and b.context.tail_messages)
      snapshots[b.request_id] = true
    elseif b.kind == "conversation.query.rejected" and b.code == cap_code then
      assert(query_kind[b.request_id] and not rejections[b.request_id])
      rejections[b.request_id] = b
    elseif b.kind == "conversation.context.compact.request" then
      assert((facet_case or snapshots[history_id]) and not compaction_id)
      compaction_id = b.request_id
    elseif b.kind == "conversation.fact.recorded" and b.event.kind == "context_compaction_failed" then
      compaction_terminal = b.event
    elseif b.kind == "conversation.fact.recorded" and b.event.kind == "turn_failed" then
      failed_turn = b.event
    elseif b.kind == "mag.run_result" then
      run_id = b.run_id
    elseif b.kind == "chat.error.append" then
      visible_error = b.message
    elseif b.kind == "agentic_loop.request_completed" then
      if b.request_id == "initial" then
        assert(b.status == "success" and b.answer == "mock answer" and snapshots[model_id], nefor.json.encode(b))
        if terminal_case then assert(snapshots[terminal_id]) end
        seed()
      elseif b.request_id == "oversized" then
        assert(stage == "seeded" and b.status == "error" and b.error.code == cap_code, nefor.json.encode(b))
        local message = assert_rejected(model_id)
        assert(failed_turn.conversation_id == conversation_id and failed_turn.run_id == run_id)
        assert(failed_turn.detail.error.code == cap_code and failed_turn.detail.error.message == message)
        if terminal_case then message = assert_rejected(terminal_id) end
        assert(visible_error == message and b.error.message == message and loop.is_ready())
        stage = "failed"
        if model_case then compact() else finish() end
      elseif b.request_id == "continued" then
        assert(b.status == "success" and b.answer == "mock answer" and snapshots[model_id], nefor.json.encode(b))
        assert(snapshots[history_id])
        finish()
      end
    elseif b.kind == "chat.compaction.failed" then
      check_advice(b.message)
      if model_case then
        assert(stage == "failed" and b.message == assert_rejected(history_id) and not compaction_id)
      else
        assert(delta_case and snapshots[history_id] and not compaction_delta)
        assert(compaction_terminal.request_id == compaction_id and compaction_terminal.conversation_id == conversation_id)
        assert(compaction_terminal.error.code == cap_code and b.message == cap_code .. ": " .. compaction_terminal.error.message)
        assert(loop.is_ready())
      end
      assert(not reader:context(conversation_id).pending_compaction)
      finish()
    elseif b.kind == "chat.compaction.commit" then
      assert(recovery_case and compaction_id == b.request_id and compaction_delta == b.request_id)
      assert(not reader:context(conversation_id).pending_compaction)
      submit("continued")
    end
  end }
  sessions.init()
end
