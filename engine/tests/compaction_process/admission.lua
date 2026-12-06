local actor = require("core.actor")
local envelope = require("core.envelope")
local example = ROOT .. "/examples/nefor-agent"
local model_case = CASE == "admission-model"
local terminal_case = CASE == "admission-terminal"
local facet_case = CASE == "admission-facet" or CASE == "admission-native-oversized-facet"
local recovery_case = CASE == "admission-recovery"
local native_oversized = CASE:match("^admission%-native%-oversized") ~= nil
local mib = 1024 * 1024

local function emit(body) envelope.emit_as("test-driver", nil, body) end
local function submit(id) emit { kind = "chat.input.submit", submission_id = id, text = id } end
local function compact() emit { kind = "chat.compaction.request", trigger = "manual" } end
local function image_admission(reader, sessions)
  local phase = os.getenv("COMPACTION_TEST_PHASE")
  local resuming = phase == "resume"
  local conversation_id, session_id = "image-conversation", nil
  local tool_id = "image-result"
  -- Base64 size for a 4 MiB read_image payload: even three copies exceed 16 MiB.
  local data = string.rep("a", 5592405) .. "A=="
  local media = { type = "media", media_type = "image/png", filename = "fixture.png", data = data }
  local completion, canonical, settlement, requested, ready, provider_ready, live_lane
  local occurrences = require("libs.conversation-manager.image-occurrences").new()
  local function seed()
    local function append(id, kind, fields)
      fields.kind, fields.event_id, fields.conversation_id = kind, id, conversation_id
      emit { kind = "conversation.fact.append", fact = fields, image_append_id = id == "media" and (fields.sequence and "rejected-image-attempt" or "direct-image-attempt") or nil }
    end
    submit("open-image-session")
    append("created", "created", { provenance = { provider = "gpt", model = "gpt-test" } })
    append("assistant", "message_started", { message_id = "assistant", role = "assistant" })
    append("exchange", "tool_exchange_started", { exchange_id = "image", message_id = "assistant" })
    append("call", "tool_call_completed", { exchange_id = "image",
      call = { id = "call-image", name = "read_image", arguments = { path = "fixture.png" } } })
    append("assistant-done", "message_completed", { message_id = "assistant" })
    append("tool", "message_started", { message_id = tool_id, role = "tool", tool_call_id = "call-image" })
    append("media", "tool_result_recorded", { exchange_id = "image", sequence = 1,
      result = { type = "media", media_type = "image/png", filename = "fixture.png", data = "Yg==" },
      allocation = "continuation" })
    append("media", "tool_result_recorded", { exchange_id = "image", result = media, allocation = "continuation" })
    append("tool-done", "message_completed", { message_id = tool_id })
  end
  local function request()
    local context = assert(reader:context(conversation_id))
    assert(context.messages[2].content.data == data, "local canonical context lost the image")
    requested = true
    emit { kind = "conversation.provider.invoke", request_id = phase, conversation_id = conversation_id,
      provider = "gpt", model = "gpt-test", approval_policy = "Default" }
  end
  actor.spawn { name = "image-admission-driver", receive_msg = function(entry)
    local env = nefor.json.decode(entry.payload)
    local b = env.body
    -- One evidence lane per process phase. In the resume phase it also folds
    -- the replayed rows, which is enough for this driver's single image.
    live_lane = live_lane or { requests = {}, routes = {}, actions = {}, pending = {} }
    local source_occurrence = occurrences:observe(live_lane, b, env.from)
    if source_occurrence and not b.fact.sequence then canonical = #entry.payload + 1 end
    if b.kind == "conversation.fact.rejected" and b.image_acceptance then
      assert(b.code == "sequence_manager_owned")
      assert(not occurrences:reject(live_lane, b))
    end
    if b.kind == "sessions.session_start" then
      session_id = b.session_id
      if not resuming then seed() end
    elseif b.kind == "conversation.fact.recorded" and b.event.event_id == "media" then
      assert(b.event.result.data == nil and #entry.payload < 4096)
      assert(assert(occurrences:resolve(live_lane, b)).result.data == data)
    elseif b.kind == "conversation.projection.delta" and b.conversation_id == conversation_id then
      if b.change.kind == "tool_result_recorded" then
        settlement = #entry.payload + 1
      elseif b.change.kind == "message_completed" and b.change.message.id == tool_id then
        assert((b.replay == true) == resuming)
        completion = #entry.payload + 1
        for _, message in ipairs({ b.change.message, b.change.context_messages[1] }) do
          assert(message.content == nil and #message.structured == 0 and #message.chunks == 0)
          assert(message.tool_image_media_type == "image/png" and message.status == "completed")
        end
      end
    elseif b.kind == "conversation.fact.recorded" and b.event.event_id == "tool-done" and not resuming then
      -- Enqueue a barrier after publication, even if the completion delta was rejected.
      emit { kind = "fixture.image-ready" }
    elseif b.kind == "fixture.image-ready" or (resuming and b.kind == "sessions.replay.end") then
      ready = true
    elseif b.kind == "gpt.hello" and not env.replay then
      provider_ready = true
    elseif requested and b.kind == "conversation.provider.event.reported" and b.event == "completed"
        and b.request_id == phase then
      local file = resuming and "result.json" or "image-seed.json"
      local f = assert(io.open(DIR .. "/" .. file, "w"))
      f:write(nefor.json.encode { session_id = session_id, canonical = canonical, settlement = settlement,
        completion = completion or 0 }); f:close()
      nefor.engine.shutdown { code = 0, reason = "image admission fixture complete", grace_ms = 1000 }
    end
    if ready and provider_ready and not requested then
      local runtime = require("libs.conversation-manager.runtime")
      local late = runtime.build { emit = function() end }
      nefor.bus.on_event("*", function(row, before_attachment)
        late.receive_msg(row, before_attachment)
        if not requested then
          local context = late._internals.reader():context(conversation_id)
          if context and context.messages[2] then
            assert(context.messages[2].content.data == data, "late fold lost image bytes")
            request()
          end
        end
      end)
      ready = false
    end
  end }
  if resuming then
    local f = assert(io.open(DIR .. "/image-seed.json", "r"))
    local saved = nefor.json.decode(f:read("*a")); f:close()
    sessions.init(saved.session_id)
  else
    sessions.init()
  end
end

return function(service)
  local reader = service:reader()
  local sessions = assert(require("libs.sessions").new { root = DIR .. "/sessions" })
  if CASE == "admission-image" then
    actor.spawn(sessions)
    return image_admission(reader, sessions)
  end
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
      source_dir = example, entry = "agentic-loop/lead.mag",
      module_roots = { ROOT .. "/mag/lib", example .. "/mag/lib" },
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

  local conversation_id, failed_turn, stage
  local query_kind, snapshots, rejections = {}, {}, {}
  local history_id, terminal_id, model_id, compaction_id, compaction_delta, compaction_completed, compaction_refresh
  local seed_writer = native_oversized and service:writer()
  local function seed()
    local function append(event_id, kind, fields)
      fields.event_id = "seed/" .. event_id
      fields.kind, fields.conversation_id = kind, conversation_id
      if native_oversized then
        -- An oversized completed message cannot be seeded over the projection
        -- bus: its completion delta copies the whole message. Seed canonical
        -- facts directly so only the real native append tests frame admission.
        assert(seed_writer:append(fields))
      else
        emit { kind = "conversation.fact.append", fact = fields }
      end
    end
    append("turn", "turn_started", { turn_id = "seed-turn", run_id = "seed-run" })
    -- Five 1 MiB messages put the full history over the 16 MiB cap while the
    -- provider request built from it stays well below it.
    local count = (recovery_case or native_oversized) and 1 or 5
    local bytes = native_oversized and 17 * mib or (recovery_case and 1024 or mib)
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

  local function finish(diagnostic, code)
    local f = assert(io.open(DIR .. "/result.json", "w"))
    f:write(nefor.json.encode { case = CASE, diagnostic = diagnostic, code = code }); f:close()
    nefor.engine.shutdown { code = 0, reason = "conversation admission fixture complete", grace_ms = 1000 }
  end

  local broker, facet
  if facet_case then
    broker = dofile(ROOT .. "/plugins/mag/lua/mag-kernel/compaction-broker.lua").new {
      scope = "admission-facet", emit = emit, live = function() return true end,
      complete = function() end,
    }
    facet = broker.facet("test-owner")
  end

  local function seeded()
    stage = "seeded"
    if facet_case then
      -- The MAG path: read the model view, then request compaction of the
      -- whole history without the lead's history read.
      facet.read({ conversation_id = conversation_id, provider = "gpt", model = "gpt-test", view = "model" }, function(outcome)
        assert(outcome.kind == "Ok")
        local context = outcome.value.context
        assert(context.messages == nil and context.tail_messages == nil and context.history_length > 0)
        local operation
        operation = facet.request_compaction({ conversation_id = conversation_id, provider = "gpt", model = "gpt-test",
          history_id = context.history_id, epoch_id = context.policy_state.epoch_id,
          context_watermark = context.watermark, history_cutoff = context.history_length, trigger = "manual",
        }, function(result)
          assert(operation.id == compaction_id and compaction_delta == compaction_id)
          local canonical = reader:context(conversation_id, { view = "model" })
          assert(not canonical.pending_compaction)
          if native_oversized then
            assert(result.kind == "Error" and not canonical.compaction)
            finish(result.error.message, result.error.code)
          else
            assert(result.kind == "Ok" and canonical.compaction.request_id == compaction_id)
            finish()
          end
        end)
      end)
    elseif recovery_case or native_oversized then compact() else submit("oversized") end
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
      local op = assert(b.change.compaction)
      assert(b.change.context == nil and b.change.input == nil)
      assert(op.request_id == b.change.request_id and op.request_id == compaction_id
        and op.conversation_id == conversation_id and b.conversation_id == conversation_id
        and op.status == "pending" and op.trigger == "manual")
      compaction_delta = b.change.request_id
    elseif b.kind == "conversation.projection.delta" and b.change.kind == "context_compaction_completed" then
      assert((model_case or recovery_case or facet_case) and not compaction_completed and b.conversation_id == conversation_id
        and b.change.request_id == compaction_id and b.change.request_id == compaction_delta)
      compaction_completed = b.change.request_id
    elseif b.kind == "conversation.fact.recorded" and b.event.event_id == "seed/done" then
      seeded()
    elseif b.kind == "conversation.context.request" then
      assert(not query_kind[b.request_id])
      if b.request_id:match("^conversation%-context%-") and compaction_completed and not compaction_refresh then
        assert(b.view == "model" and b.conversation_id == conversation_id)
        compaction_refresh = b.request_id; query_kind[b.request_id] = "compaction_refresh"
      elseif b.request_id:match("^conversation%-context%-") then
        history_id = b.request_id; query_kind[b.request_id] = "history"
        assert(b.view == "model")
      elseif b.request_id:match("^lead%-terminal%-") then
        terminal_id = b.request_id; query_kind[b.request_id] = "terminal"
        assert(b.view == "deliveries" and b.turn_id)
      else
        model_id = b.request_id; query_kind[b.request_id] = "model"
        assert(b.view == "model")
      end
    elseif b.kind == "conversation.context.snapshot" then
      local kind = query_kind[b.request_id]
      if kind == "model" or kind == "history" or kind == "compaction_refresh" then
        assert(b.context.messages == nil and b.context.tail_messages == nil, "model view carries no message lists")
      elseif kind then
        assert(b.context.messages and b.context.tail_messages == nil, "terminal view carries delivery receipts only")
        for _, delivery in ipairs(b.context.messages) do assert(delivery.delivery_id and not delivery.content) end
      end
      snapshots[b.request_id] = true
      if kind == "compaction_refresh" then
        assert(b.found and b.conversation_id == conversation_id
          and b.context.compaction.request_id == compaction_completed)
        assert(not reader:context(conversation_id, { view = "model" }).pending_compaction)
        submit("continued")
      end
    elseif b.kind == "conversation.query.rejected" and b.code == "conversation_context_too_large" then
      assert(query_kind[b.request_id] and not rejections[b.request_id])
      rejections[b.request_id] = b
    elseif b.kind == "conversation.context.compact.request" then
      assert((facet_case or snapshots[history_id]) and not compaction_id)
      compaction_id = b.request_id
    elseif b.kind == "conversation.fact.recorded" and b.event.kind == "turn_failed" then
      failed_turn = b.event
    elseif b.kind == "conversation.fact.recorded" and b.event.kind == "context_compaction_failed" then
      assert(b.event.request_id == compaction_id)
    elseif b.kind == "agentic_loop.request_completed" then
      if b.request_id == "initial" then
        assert(b.status == "success" and b.answer == "mock answer" and snapshots[model_id], nefor.json.encode(b))
        if terminal_case then assert(snapshots[terminal_id]) end
        seed()
        if native_oversized then seeded() end
      elseif b.request_id == "oversized" and model_case then
        -- The history is over the cap, yet the turn runs: neither the model
        -- view nor the provider request carries it twice.
        assert(stage == "seeded" and b.status == "success" and b.answer == "mock answer", nefor.json.encode(b))
        assert(snapshots[model_id] and not rejections[model_id] and not failed_turn)
        stage = "turned"
        compact()
      elseif b.request_id == "oversized" then
        assert(terminal_case and stage == "seeded" and b.status == "success" and b.answer == "mock answer", nefor.json.encode(b))
        assert(snapshots[model_id] and not rejections[model_id] and not failed_turn)
        assert(snapshots[terminal_id] and not rejections[terminal_id], "terminal delivery query must fit")
        finish()
      elseif b.request_id == "continued" then
        assert(b.status == "success" and b.answer == "mock answer" and snapshots[model_id], nefor.json.encode(b))
        assert(snapshots[history_id])
        finish()
      end
    elseif b.kind == "conversation.projection.delta" and b.change.kind == "context_compaction_failed" then
      -- The failure both frontends display; the loop publishes no receipt of its own.
      local op = assert(b.change.compaction)
      assert(native_oversized and stage == "seeded" and b.conversation_id == conversation_id
        and op.request_id == compaction_id and compaction_delta == compaction_id and op.status == "failed",
        nefor.json.encode(b))
      local canonical = reader:context(conversation_id, { view = "model" })
      assert(not canonical.pending_compaction and not canonical.compaction)
      if not facet_case then
        assert(snapshots[history_id] and not rejections[history_id])
        local error = assert(op.error)
        finish(error.message, error.code)
      end
    elseif (b.kind == "chat.compaction.commit" or b.kind == "chat.compaction.failed") and message.from == "engine"
        and entry.origin == "step" and entry.target == "nefor-tui" and not entry.historical then
      -- Actor handlers catch Lua errors. Fail the actual process, not only
      -- this callback, if a retired engine receipt becomes live again. The
      -- canonical failure arrives first and may already have requested a
      -- clean shutdown, so also overwrite the result the test reads.
      local reason = "duplicate loop compaction receipt " .. b.kind
      local f = assert(io.open(DIR .. "/result.json", "w"))
      f:write(nefor.json.encode { case = reason, diagnostic = reason, code = reason }); f:close()
      nefor.engine.shutdown { code = 1, reason = reason, grace_ms = 1000 }
    end
  end }
  sessions.init()
end
