local actor = require("core.actor")
local envelope = require("core.envelope")
local function emit(body) envelope.emit_as("test-driver", nil, body) end
local function submit(id) emit { kind = "chat.input.submit", submission_id = id, text = id } end
local function image_admission(reader, sessions)
  local phase = os.getenv("COMPACTION_TEST_PHASE")
  local conversation_id, session_id = "image-conversation", nil
  local tool_id = "image-result"
  -- Base64 size for a 4 MiB read_image payload.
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
    -- One evidence lane for this driver's single image.
    live_lane = live_lane or { requests = {}, routes = {}, actions = {}, pending = {} }
    local source_occurrence = occurrences:observe(live_lane, b, env.from)
    if source_occurrence and not b.fact.sequence then canonical = #entry.payload + 1 end
    if b.kind == "conversation.fact.rejected" and b.image_acceptance then
      assert(b.code == "sequence_manager_owned")
      assert(not occurrences:reject(live_lane, b))
    end
    if b.kind == "sessions.session_start" then
      session_id = b.session_id
      seed()
    elseif b.kind == "conversation.fact.recorded" and b.event.event_id == "media" then
      assert(b.event.result.data == nil and #entry.payload < 4096)
      assert(assert(occurrences:resolve(live_lane, b)).result.data == data)
    elseif b.kind == "conversation.projection.delta" and b.conversation_id == conversation_id then
      if b.change.kind == "tool_result_recorded" then
        settlement = #entry.payload + 1
      elseif b.change.kind == "message_completed" and b.change.message.id == tool_id then
        completion = #entry.payload + 1
        for _, message in ipairs({ b.change.message, b.change.context_messages[1] }) do
          assert(message.content == nil and #message.structured == 0 and #message.chunks == 0)
          assert(message.tool_image_media_type == "image/png" and message.status == "completed")
        end
      end
    elseif b.kind == "conversation.fact.recorded" and b.event.event_id == "tool-done" then
      -- Enqueue a barrier after publication, even if the completion delta was rejected.
      emit { kind = "fixture.image-ready" }
    elseif b.kind == "fixture.image-ready" then
      ready = true
    elseif b.kind == "gpt.hello" then
      provider_ready = true
    elseif requested and b.kind == "conversation.provider.event.reported" and b.event == "completed"
        and b.request_id == phase then
      local f = assert(io.open(DIR .. "/result.json", "w"))
      f:write(nefor.json.encode { session_id = session_id, canonical = canonical, settlement = settlement,
        completion = completion or 0 }); f:close()
      nefor.engine.exit(0)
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
  sessions.init()
end

return function(service)
  local sessions = assert(require("libs.sessions").new { root = DIR .. "/sessions" })
  actor.spawn(sessions)
  return image_admission(service:reader(), sessions)
end
