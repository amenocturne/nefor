local conversation_protocol = require("nefor.conversation_protocol")
local completed_text = require("nefor.completed_text_projection")
local chat_text = require("nefor.chat_text")
local image = require("nefor.image_media")
local images = require("libs.conversation-manager.image-occurrences")
local domain = require("libs.conversation-manager.domain")
local canonical_projection = require("libs.conversation-manager.projection")

local M = {}

local function copy_map(source)
  local out = {}
  for key, value in pairs(source or {}) do out[key] = value end
  return out
end

local function initial(active_conversation_id, facts)
  return {
    active_conversation_id = active_conversation_id,
    messages = {},
    exchanges = {},
    turn_text = {},
    user_prompts = {},
    history_head = {},
    pending_edit = nil,
    facts = facts or { conversations = {}, rewinds = {}, tool_text = {} },
  }
end

function M.new()
  return initial(nil)
end

local function action(actions, kind, fields)
  local value = { kind = kind }
  for key, item in pairs(fields or {}) do value[key] = item end
  actions[#actions + 1] = value
end

local function terminal_text(terminal)
  if type(terminal) ~= "table" then return nil end
  if type(terminal.error) == "string" then return terminal.error end
  if type(terminal.message) == "string" then return terminal.message end
  if type(terminal.reason) == "string" then return terminal.reason end
  return nil
end

-- Hidden messages never become conversation on a surface. Diagnostic messages
-- remain model context; discarded transport attempts are audit-only. Either may
-- be classified only after content streamed, so the surface must retract it.
local function hidden(message)
  return type(message) == "table"
    and (message.visibility == "diagnostic" or message.visibility == "discarded")
end

local function record_message(state, message)
  if type(message) ~= "table" or type(message.id) ~= "string" then return end
  local previous = state.messages[message.id] or {}
  state.messages[message.id] = {
    role = message.role,
    turn_id = message.turn_id,
    authored_prompt = message.authored_prompt or previous.authored_prompt,
    display_text = message.display_text or previous.display_text,
    visibility = message.visibility or previous.visibility or "transcript",
    streamed = previous.streamed == true,
  }
  if type(message.history_id) == "table" then state.history_head = message.history_id end
end

-- Returns true when a terminal fact hides a message from the surface, retracting
-- anything already streamed for it.
local function settle_hidden(state, actions, message)
  local recorded = state.messages[type(message) == "table" and message.id or ""]
  local was_streamed = type(recorded) == "table" and recorded.streamed == true
  record_message(state, message)
  if not hidden(message) then return false end
  if was_streamed then
    action(actions, "message_discarded", {
      message_id = message.id,
      turn_id = message.turn_id,
    })
  end
  return true
end

local function visible_text(message)
  if type(message) ~= "table" then return "" end
  local text = chat_text.display_text(message, type(nefor) == "table" and nefor.json or nil)
  if text ~= "" then return text end
  if type(message.display_text) == "string" then return message.display_text end
  return ""
end

local function exchange_arguments(exchange)
  local arguments = type(exchange) == "table" and exchange.arguments or nil
  if type(arguments) == "table" then
    return arguments.arguments or arguments.args or arguments
  end
  return arguments or {}
end

local function remember_user_prompt(state, message)
  if type(message.history_id) ~= "table" or message.status ~= "completed"
      or (message.visibility or "transcript") ~= "transcript" then return end
  local text = chat_text.text(message)
  if text == nil then return end
  state.user_prompts[#state.user_prompts + 1] = {
    message_id = message.id,
    text = text,
  }
end

local function message_completed(state, actions, message)
  if settle_hidden(state, actions, message) then return end
  if type(message) ~= "table" then return end
  if message.role == "user" and message.input_cause ~= "internal_async_completion" then
    local text = visible_text(message)
    local recorded = state.messages[message.id]
    if text == "" and type(recorded) == "table"
        and type(recorded.display_text) == "string" then text = recorded.display_text end
    remember_user_prompt(state, message)
    action(actions, "message", {
      role = message.role,
      text = text,
      message_id = message.id,
      turn_id = message.turn_id,
      submission_ids = message.submission_ids,
    })
  elseif message.role == "assistant" then
    action(actions, "assistant_completed", {
      text = message.text or "",
      message_id = message.id,
      turn_id = message.turn_id,
      terminal = message.terminal,
    })
  end
end

local function complete_tool_message(actions, message)
  if message and message.tool_allocation == "continuation" and not hidden(message) then
    local output = message.content
    if message.tool_image_media_type then output = "[Image result: " .. message.tool_image_media_type .. "]" end
    if output == nil then return end
    action(actions, "tool_completed", {
      exchange_id = message.tool_exchange_id,
      output = output,
      error = message.tool_error,
      completion_delivery = message.completion_delivery,
      turn_id = message.turn_id,
    })
  end
end

local function snapshot_actions(state, projection, actions, ordered)
  state.messages = {}
  state.exchanges = {}
  state.turn_text = {}
  state.user_prompts = {}
  state.history_head = projection.history_head or {}
  state.pending_edit = projection.pending_edit
  action(actions, "snapshot_reset", {})

  local exchange_by_id = {}
  local exchange_by_call_id = {}
  local tool_message_by_call_id = {}
  for _, exchange in ipairs(projection.exchanges or {}) do
    exchange_by_id[exchange.id] = exchange
    if type(exchange.tool_call_id) == "string" then
      exchange_by_call_id[exchange.tool_call_id] = exchange
    end
  end
  for _, message in ipairs(projection.messages or {}) do
    if message.role == "tool" and type(message.tool_call_id) == "string" then
      tool_message_by_call_id[message.tool_call_id] = true
    end
  end

  local function complete_exchange(exchange)
    if type(exchange) ~= "table" or exchange.allocation == "continuation" then return end
    if exchange.status ~= "result" and exchange.status ~= "error" then return end
    local is_error = exchange.status == "error"
    local output = exchange.result
    if is_error then output = exchange.error end
    if image.is_image_reference(output) or images.is_image_metadata(output) then output = nil end
    action(actions, "tool_completed", {
      exchange_id = exchange.id,
      output = output,
      error = is_error,
      completion_delivery = exchange.completion_delivery,
    })
  end

  for _, message in ipairs(projection.messages or {}) do
    record_message(state, message)
    if hidden(message) then
      -- Hidden messages never replay into the transcript.
    elseif message.role == "assistant" then
      local has_reasoning = type(message.reasoning) == "string" and message.reasoning ~= ""
      local has_text = type(message.text) == "string" and message.text ~= ""
      if ordered and message.status == "open" and (has_reasoning or has_text) then
        -- Later completion can still hide this partially rendered message.
        state.messages[message.id].streamed = true
      end
      if has_reasoning then
        action(actions, "reasoning_delta", {
          text = message.reasoning, message_id = message.id, turn_id = message.turn_id,
        })
      end
      if has_text then
        action(actions, "text_delta", {
          text = message.text, message_id = message.id, turn_id = message.turn_id,
        })
        if message.turn_id ~= nil then state.turn_text[message.turn_id] = message.text end
      end
      for _, call in ipairs(message.tool_calls or {}) do
        local exchange = exchange_by_id[call.id] or exchange_by_call_id[call.id]
        local exchange_id = exchange and exchange.id or call.id
        -- In an ordered private restore this can be a provisional call
        -- without its final ID or name. Wait for recorded completion.
        if not ordered or (type(call.name) == "string" and call.name ~= "" and exchange_id ~= nil) then
          state.exchanges[exchange_id] = call.status
          action(actions, "tool_started", {
            exchange_id = exchange_id,
            name = call.name,
            arguments = exchange_arguments(exchange or call),
            turn_id = message.turn_id,
          })
        end
      end
      if not ordered or message.status ~= "open" then
        action(actions, "assistant_completed", {
          text = message.text or "",
          message_id = message.id,
          turn_id = message.turn_id,
          terminal = message.terminal,
        })
      end
      for _, call in ipairs(message.tool_calls or {}) do
        local exchange = exchange_by_id[call.id] or exchange_by_call_id[call.id]
        local provider_call_id = type(exchange) == "table" and exchange.tool_call_id or nil
        if provider_call_id == nil or not tool_message_by_call_id[provider_call_id] then
          complete_exchange(exchange)
        end
      end
    elseif message.role == "user" and message.input_cause ~= "internal_async_completion" then
      local text = visible_text(message)
      remember_user_prompt(state, message)
      action(actions, "message", {
        role = message.role,
        text = text,
        message_id = message.id,
        turn_id = message.turn_id,
        submission_ids = message.submission_ids,
      })
    elseif message.role == "tool" then
      complete_tool_message(actions, message)
      complete_exchange(exchange_by_id[message.tool_exchange_id] or exchange_by_call_id[message.tool_call_id])
    end
  end
  for _, turn in ipairs(projection.turns or {}) do
    if turn.status ~= "open" then
      action(actions, "turn_restored", {
        turn_id = turn.id,
        run_id = turn.run_id,
        status = turn.status,
        terminal = turn.terminal,
      })
    end
  end
  for _, compaction in ipairs(projection.compactions or {}) do
    action(actions, "compaction_" .. compaction.status, { compaction = compaction })
  end
  action(actions, "response_usage_restored", { response_usage = projection.response_usage })
  if type(projection.pending_edit) == "table" then
    action(actions, "rewind_restored", { pending_edit = projection.pending_edit })
  end
end

local function fold_recorded(facts, body, cold, ordered)
  if body.duplicate then return end
  local event = body.event
  local id = event.conversation_id
  -- The transcript projector excludes image references from continuation
  -- text allocation. Mark recorded metadata locally, never resolve the image.
  if cold and event.kind == "tool_result_recorded" and images.is_image_metadata(event.result) then
    event = copy_map(event)
    event.result = copy_map(event.result)
    event.result.occurrence = event.event_id
  end
  local folded, failure = domain.fold(facts.conversations[id], event)
  if not folded then
    error(("chat cannot fold %s at %s:%s: %s"):format(
      event.kind, id, event.sequence, failure.code))
  end
  facts.conversations[id] = folded
  local tool_text = canonical_projection.capture_tool_text(folded, event)
  if tool_text then
    local by_sequence = facts.tool_text[id] or {}
    by_sequence[event.sequence] = tool_text
    facts.tool_text[id] = by_sequence
  end
  if (not cold or ordered) and event.kind == "rewind_committed" then
    -- Replay can deliver later facts before this rewind's projection marker.
    -- Capture the branch at the fact, not at marker delivery.
    local rewinds = facts.rewinds[id] or {}
    rewinds[event.sequence] = canonical_projection.transcript(folded)
    facts.rewinds[id] = rewinds
  end
  return folded, event
end

function M.fold_cold(state, body)
  if body.duplicate then return end
  fold_recorded(state.facts, body, true)
  if body.event.kind == "active_selected" then state.active_conversation_id = body.event.conversation_id end
end

function M.present_cold(state)
  local id = state.active_conversation_id
  local actions = {}
  if id then
    local projection = canonical_projection.transcript(state.facts.conversations[id])
    projection.pending_edit = nil
    action(actions, "active_changed", { conversation_id = id })
    snapshot_actions(state, projection, actions)
  end
  return actions
end

function M.reduce(previous, body)
  previous = previous or M.new()
  if type(body) ~= "table" then return previous, {} end

  if body.kind == conversation_protocol.fact_recorded.kind then
    fold_recorded(previous.facts, body)
    return previous, {}
  end

  if body.kind == conversation_protocol.active_changed.kind then
    if type(body.conversation_id) ~= "string" or body.conversation_id == "" then
      return initial(nil, previous.facts), { { kind = "active_cleared" } }
    end
    if previous.active_conversation_id == body.conversation_id then return previous, {} end
    return initial(body.conversation_id, previous.facts), {
      { kind = "active_changed", conversation_id = body.conversation_id },
    }
  end

  local active = previous.active_conversation_id
  local change, by_sequence, sequence, consumed
  if body.kind == conversation_protocol.projection_delta.kind then
    if type(body.change) ~= "table" or type(body.change.kind) ~= "string" then return previous, {} end
    by_sequence = previous.facts.tool_text[body.conversation_id]
    sequence = type(body.sequence) == "number" and body.sequence or nil
    local wire = body.change
    if wire.completed_text_message ~= nil then
      if active == nil or body.conversation_id ~= active then return previous, {} end
      wire = completed_text.decode(wire)
    end
    change, consumed = canonical_projection.resolve_tool_text(wire, by_sequence and sequence and by_sequence[sequence])
    if not change then return previous, {} end
  end

  local replacement
  if change and change.kind == "rewind_committed" then
    local rewinds = previous.facts.rewinds[body.conversation_id]
    replacement = rewinds and rewinds[body.sequence]
    if not replacement then return previous, {} end
    rewinds[body.sequence] = nil
  end
  if sequence then canonical_projection.retire_tool_text(by_sequence, sequence, consumed) end
  if active == nil or body.conversation_id ~= active then return previous, {} end

  local state = {
    active_conversation_id = active,
    facts = previous.facts,
    messages = copy_map(previous.messages),
    exchanges = copy_map(previous.exchanges),
    turn_text = copy_map(previous.turn_text),
    user_prompts = {},
    history_head = previous.history_head,
    pending_edit = previous.pending_edit,
  }
  for index, prompt in ipairs(previous.user_prompts or {}) do state.user_prompts[index] = prompt end
  local actions = {}

  if body.kind == conversation_protocol.snapshot.kind then
    if body.found == true and type(body.projection) == "table" then
      snapshot_actions(state, body.projection, actions)
    end
    return state, actions
  end
  if not change then return previous, {} end
  local kind = change.kind
  if replacement then
    snapshot_actions(state, replacement, actions)
    return state, actions
  end
  if kind == "conversation_created" then
    action(actions, "conversation_created", { conversation_id = active })
  elseif kind == "turn_started" then
    action(actions, "turn_started", {
      turn_id = change.turn_id,
      run_id = change.run_id,
    })
  elseif kind == "message_started" then
    local clears_rewind = state.pending_edit ~= nil
      and type(change.message) == "table" and change.message.role == "user"
    record_message(state, change.message)
    if clears_rewind then
      state.pending_edit = nil
      action(actions, "rewind_cleared", {})
    end
  elseif kind == "content_chunk_appended" then
    local message = state.messages[change.message_id]
    local chunk = change.chunk
    if hidden(message) then
      -- Model context only; no delta reaches the transcript.
    elseif message and message.role == "user" and type(chunk) == "table"
        and chunk.kind == "structured" and message.display_text == nil then
      message = copy_map(message)
      state.messages[change.message_id] = message
      message.display_text = chat_text.display_text({
        role = "user", authored_prompt = message.authored_prompt, structured = { chunk.data },
      }, type(nefor) == "table" and nefor.json or nil)
    elseif message and message.role == "assistant" and type(chunk) == "table"
        and type(chunk.data) == "string" and chunk.data ~= "" then
      message = copy_map(message)
      state.messages[change.message_id] = message
      message.streamed = true
      if chunk.kind == "text" then
        if message.turn_id ~= nil then
          state.turn_text[message.turn_id] = (state.turn_text[message.turn_id] or "") .. chunk.data
        end
        action(actions, "text_delta", {
          text = chunk.data, message_id = change.message_id, turn_id = message.turn_id,
        })
      elseif chunk.kind == "reasoning" then
        action(actions, "reasoning_delta", {
          text = chunk.data, message_id = change.message_id, turn_id = message.turn_id,
        })
      end
    end
  elseif kind == "message_completed" then
    message_completed(state, actions, change.message)
    complete_tool_message(actions, change.message)
  elseif kind == "message_interrupted" then
    if settle_hidden(state, actions, change.message) then return state, actions end
    complete_tool_message(actions, change.message)
    action(actions, "message_interrupted", {
      message = change.message,
      turn_id = change.turn_id,
    })
  elseif kind == "tool_exchange_started" or kind == "tool_call_completed" then
    local exchange = change.exchange or {}
    state.exchanges[exchange.id] = exchange.status
    action(actions, "tool_started", {
      exchange_id = exchange.id,
      name = exchange.name,
      arguments = exchange_arguments(exchange),
      turn_id = change.turn_id,
    })
  elseif kind == "tool_result_recorded" or kind == "tool_error_recorded" then
    local exchange = change.exchange or {}
    state.exchanges[exchange.id] = exchange.status
    if exchange.allocation ~= "continuation" then
      local is_error = kind == "tool_error_recorded"
      local output = exchange.result
      if is_error then output = exchange.error end
      action(actions, "tool_completed", {
        exchange_id = exchange.id,
        output = output,
        error = is_error,
        completion_delivery = exchange.completion_delivery,
        turn_id = change.turn_id,
      })
    end
  elseif kind == "retry_started" then
    action(actions, "retry_started", {
      retry = change.retry,
      turn_id = change.turn_id,
    })
  elseif kind == "turn_completed" or kind == "turn_failed" or kind == "turn_interrupted" then
    action(actions, kind, {
      turn_id = change.turn_id,
      run_id = change.run_id,
      terminal = change.terminal,
      answer = state.turn_text[change.turn_id],
    })
  elseif kind == "response_usage_recorded" then
    action(actions, "response_usage_updated", { response_usage = change.response_usage })
  elseif kind == "context_compaction_pending" then
    action(actions, "compaction_pending", { compaction = change.compaction })
  elseif kind == "context_compaction_completed" then
    action(actions, "compaction_completed", { compaction = change.compaction })
  elseif kind == "context_compaction_failed" then
    action(actions, "compaction_failed", { compaction = change.compaction })
  elseif kind == "conversation_interrupted" or kind == "conversation_failed" then
    action(actions, kind, {
      terminal = change.terminal,
      message = terminal_text(change.terminal),
    })
  end
  for _, message in ipairs(change.context_message_updates or {}) do
    complete_tool_message(actions, message)
  end
  return state, actions
end

-- Facts already arrived in log order on the prepared private channel. Derive
-- the same display changes locally; never publish them or replay provider work.
function M.fold_cold_ordered(state, body)
  local folded, event = fold_recorded(state.facts, body, true, true)
  if not event then return state, {} end
  if event.kind == "active_selected" then
    local next_state, actions = M.reduce(state, conversation_protocol.active_changed { conversation_id = event.conversation_id })
    if next_state ~= state then
      snapshot_actions(next_state, canonical_projection.transcript(folded), actions, true)
      for i = #folded.turns, 1, -1 do
        local turn = folded.turns[i]
        if turn.status == "open" then
          action(actions, "restore_open_boundary", { turn_id = turn.id })
          break
        end
      end
    end
    return next_state, actions
  end
  if event.kind == "context_compaction_requested" then return state, {} end
  local change = canonical_projection.change(folded, event)
  if event.kind == "tool_exchange_started"
      and (type(change.exchange.name) ~= "string" or change.exchange.name == "") then
    return state, {}
  end
  local next_state, actions = M.reduce(state, conversation_protocol.projection_delta {
    conversation_id = event.conversation_id, sequence = event.sequence, change = change,
  })
  -- Diagnostic messages can advance the rewind head without a display action.
  if next_state.active_conversation_id == event.conversation_id then
    next_state.history_head = domain.copy(folded.head)
  end
  return next_state, actions
end

return M
