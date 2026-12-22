tui = { now_ms = function() return 0 end }

local manager = require("libs.conversation-manager")
local canonical_projection = require("libs.conversation-manager.projection")
local surface_projection = require("frontend.chat.conversation_projection")
local queued_input = require("frontend.chat.queued_input")
local transcript = require("frontend.chat.transcript")
local Entry = require("frontend.chat.entry")

-- What the transcript says, apart from how it is drawn: the entries that come
-- from the conversation, the person's own not yet recorded, and the rest.
local semantic = {}

local ephemeral_kinds = {
  agents_md = true,
  compaction = true,
  error = true,
  graph_result = true,
  plan = true,
  status = true,
  toast = true,
  popup = true,
  sidebar = true,
  mag_activity = true,
}

local function canonical_entry(entry)
  if type(entry) ~= "table" then return nil end
  if entry.role == "user" and type(entry.message_id) == "string" then
    return {
      kind = "message", role = "user", message_id = entry.message_id,
      turn_id = entry.turn_id, text = entry.text or "",
    }
  end
  if entry.role == "assistant" and type(entry.message_id) == "string" then
    return {
      kind = "message", role = "assistant", message_id = entry.message_id,
      turn_id = entry.turn_id, text = entry.text or "", reasoning = entry.reasoning and entry.reasoning.text or nil,
    }
  end
  if entry.kind == "tool_call" and type(entry.id) == "string" then
    return {
      kind = "exchange", exchange_id = entry.id,
      turn_id = entry.turn_id, name = entry.name, arguments = entry.arguments,
      result = entry.output, error = entry.error == true,
    }
  end
  return nil
end

function semantic.normalize(state)
  local out = { canonical = {}, local_rows = {}, ephemeral = {}, unclassified = {} }
  for index, entry in ipairs((state or {}).entries or {}) do
    local canonical = canonical_entry(entry)
    if canonical then
      out.canonical[#out.canonical + 1] = canonical
    elseif type(entry) == "table" and entry.role == "user" and type(entry.local_id) == "string" then
      out.local_rows[#out.local_rows + 1] = {
        kind = entry.local_id == state.queued_entry_id and "queued_user" or "optimistic_user",
        local_id = entry.local_id, text = entry.text or "",
      }
    else
      local row = {
        index = index,
        kind = type(entry) == "table" and (entry.kind or entry.role or "unknown") or "unknown",
        explicitly_ephemeral = type(entry) == "table" and ephemeral_kinds[entry.kind] == true or false,
      }
      if row.explicitly_ephemeral then
        out.ephemeral[#out.ephemeral + 1] = row
      else
        out.unclassified[#out.unclassified + 1] = row
      end
    end
  end
  return out
end

local function fail(message) error(message, 2) end
local function eq(actual, expected, message)
  if not manager.domain.equal(actual, expected) then
    fail((message or "values differ") .. "\nactual=" .. nefor.json.encode(actual)
      .. "\nexpected=" .. nefor.json.encode(expected))
  end
end

local function expected_rows(projection)
  local rows = {}
  local exchange_by_message = {}
  for _, exchange in ipairs(projection.exchanges or {}) do
    local list = exchange_by_message[exchange.message_id] or {}
    list[#list + 1] = exchange
    exchange_by_message[exchange.message_id] = list
  end
  for _, message in ipairs(projection.messages or {}) do
    if message.role == "user" or message.role == "assistant" then
      rows[#rows + 1] = {
        kind = "message", role = message.role, message_id = message.id,
        turn_id = message.turn_id, text = message.display_text or message.text or "",
        reasoning = message.role == "assistant" and (message.reasoning ~= "" and message.reasoning or nil) or nil,
      }
      if message.role == "assistant" then
        for _, exchange in ipairs(exchange_by_message[message.id] or {}) do
          rows[#rows + 1] = {
            kind = "exchange", exchange_id = exchange.id, turn_id = message.turn_id,
            name = exchange.name, arguments = exchange.arguments,
            result = exchange.result, error = exchange.status == "error",
          }
        end
      end
    end
  end
  return rows
end

local function apply_actions(state, actions)
  for _, item in ipairs(actions) do
    if item.kind == "snapshot_reset" then
      state.entries = {}
      state.in_flight = nil
    elseif item.kind == "turn_started" then
      state.active_turn_id = item.turn_id
    elseif item.kind == "message" then
      local reconciled, matched = queued_input.reconcile_echo(
        state, item.submission_ids, item.message_id, item.turn_id)
      if matched then state = reconciled else
        state.entries[#state.entries + 1] = Entry.bind_canonical(
          Entry.user(item.text), item.message_id, item.turn_id)
      end
    elseif item.kind == "text_delta" then
      state = transcript.append_assistant_delta(
        state, item.text, item.message_id, item.turn_id)
    elseif item.kind == "reasoning_delta" then
      state = transcript.append_reasoning_delta(
        state, item.text, item.message_id, item.turn_id)
    elseif item.kind == "assistant_completed" then
      state = transcript.finalize_assistant(
        state, item.text, nil, nil, item.message_id, item.turn_id)
    elseif item.kind == "tool_started" then
      state = transcript.upsert_tool_call(
        state, item.exchange_id, item.name, item.arguments, nil, item.turn_id)
    elseif item.kind == "tool_completed" then
      state = transcript.attach_tool_end(state, item.exchange_id, item.output, item.error)
    end
  end
  return state
end

-- Fold recorded facts the way a reopened session does.
local function reopened(facts)
  local cold = surface_projection.new()
  for _, fact in ipairs(facts) do surface_projection.add_saved_fact(cold, { event = fact }) end
  return cold
end

local function actions_for(events, projection)
  local state = surface_projection.new()
  state = select(1, surface_projection.reduce(state, {
    kind = "conversation.active.changed", conversation_id = projection.id,
  }))
  local actions = {}
  for _, event in ipairs(events) do
    local produced
    state, produced = surface_projection.reduce(state, {
      kind = "conversation.projection.delta", conversation_id = projection.id,
      change = event.change,
    })
    for _, item in ipairs(produced) do actions[#actions + 1] = item end
  end
  return actions
end

local function fixture()
  local store = manager.new()
  local events = {}
  local sequence = 0
  local current
  local function append(kind, fields)
    sequence = sequence + 1
    local fact = { event_id = "e" .. sequence, conversation_id = "790e3e94-b8c4-4c2d-92ad-a061f3a0c237", kind = kind }
    for key, value in pairs(fields or {}) do fact[key] = value end
    local conversation, err, _, recorded = store:append(fact)
    if not conversation then fail(err.code) end
    current = store:peek(conversation.id)
    local internal = current
    events[#events + 1] = { recorded = recorded, change = canonical_projection.change(internal, recorded) }
  end
  append("created")
  append("message_started", { message_id = "system-1", role = "system" })
  append("content_chunk_appended", { message_id = "system-1",
    chunk = { kind = "text", data = "system prompt" } })
  append("message_completed", { message_id = "system-1" })
  append("turn_started", { turn_id = "turn-1", run_id = "run-1" })
  append("message_started", { message_id = "user-1", turn_id = "turn-1", role = "user", submission_ids = {} })
  append("content_chunk_appended", { message_id = "user-1", turn_id = "turn-1",
    chunk = { kind = "structured", data = {
      value = { prompt = "same" },
      mag_type = { version = 1, root = { kind = "named", name = "example.LeadTurnInput" } },
    } } })
  append("message_completed", { message_id = "user-1", turn_id = "turn-1" })
  append("message_started", { message_id = "assistant-1", turn_id = "turn-1", role = "assistant" })
  append("content_chunk_appended", { message_id = "assistant-1", turn_id = "turn-1", chunk = { kind = "reasoning", data = "thinking" } })
  append("content_chunk_appended", { message_id = "assistant-1", turn_id = "turn-1", chunk = { kind = "text", data = "working" } })
  append("tool_exchange_started", { exchange_id = "exchange-1", message_id = "assistant-1", turn_id = "turn-1", tool_name = "mag" })
  append("tool_call_completed", { exchange_id = "exchange-1", turn_id = "turn-1", call = { id = "provider-1", name = "mag", arguments = { action = "apply" } } })
  append("tool_result_recorded", { exchange_id = "exchange-1", turn_id = "turn-1", result = "done" })
  append("tool_exchange_started", { exchange_id = "exchange-2", message_id = "assistant-1", turn_id = "turn-1", tool_name = "mag" })
  append("tool_call_completed", { exchange_id = "exchange-2", turn_id = "turn-1", call = { id = "provider-2", name = "mag", arguments = { action = "apply" } } })
  append("tool_result_recorded", { exchange_id = "exchange-2", turn_id = "turn-1", result = "done" })
  append("message_completed", { message_id = "assistant-1", turn_id = "turn-1" })
  append("turn_completed", { turn_id = "turn-1", run_id = "run-1" })
  append("turn_started", { turn_id = "turn-2", run_id = "run-2" })
  append("message_started", { message_id = "user-2", turn_id = "turn-2", role = "user", submission_ids = { "submit-same" } })
  append("content_chunk_appended", { message_id = "user-2", turn_id = "turn-2", chunk = { kind = "text", data = "same" } })
  append("message_completed", { message_id = "user-2", turn_id = "turn-2" })
  append("message_started", { message_id = "assistant-2", turn_id = "turn-2", role = "assistant" })
  append("content_chunk_appended", { message_id = "assistant-2", turn_id = "turn-2", chunk = { kind = "text", data = "next" } })
  append("message_completed", { message_id = "assistant-2", turn_id = "turn-2" })
  append("turn_completed", { turn_id = "turn-2", run_id = "run-2" })
  local projection = canonical_projection.conversation(
    store:peek("790e3e94-b8c4-4c2d-92ad-a061f3a0c237"))
  return events, projection
end

local events, projection = fixture()
local expected = expected_rows(projection)

local live = { entries = {}, input_value = "" }
live = queued_input.submit(live, "same", false, "submit-same")
live = apply_actions(live, actions_for(events, projection))
eq(semantic.normalize(live).canonical, expected,
  "live deltas preserve each canonical identity once in manager order")

local saved = {}
for index, event in ipairs(events) do saved[index] = event.recorded end
local cold = reopened(saved)
cold.active_conversation_id = projection.id
local replay = apply_actions({ entries = {} }, surface_projection.saved_conversation(cold))
eq(semantic.normalize(replay).canonical, expected,
  "a reopened session converges with live semantic transcript")
eq(expected[1].text, [[{"prompt":"same"}]],
  "structured local records project their generic value")
eq(expected[1].message_id, "user-1", "structured display preserves canonical identity")
eq(expected[2].role, "assistant", "structured first Task remains before assistant output")
local structured_count, plain_count = 0, 0
for _, row in ipairs(semantic.normalize(replay).canonical) do
  if row.text == [[{"prompt":"same"}]] then structured_count = structured_count + 1 end
  if row.text == "same" then plain_count = plain_count + 1 end
end
eq(structured_count, 1, "the structured local record appears once")
eq(plain_count, 1, "the later plain text remains a distinct message")

local decorated = { entries = {} }
for _, entry in ipairs(live.entries) do decorated.entries[#decorated.entries + 1] = entry end
for _, entry in ipairs({
  Entry.graph_result({ run_id = "mag-run", status = "success" }),
  Entry.compaction("complete", { request_id = "compact" }),
  { kind = "toast", text = "notice" }, { kind = "popup" }, { kind = "sidebar" },
}) do table.insert(decorated.entries, 2, entry) end
eq(semantic.normalize(decorated).canonical, expected,
  "irrelevant MAG/status/popup/sidebar rows cannot alter canonical subsequence")

local classified = semantic.normalize(decorated)
eq(#classified.ephemeral, 5, "explicit graph/compaction/toast/popup/sidebar rows are classified ephemeral")
local unknown = semantic.normalize({ entries = { { kind = "future-semantic-row" } } })
eq(#unknown.ephemeral, 0, "unknown semantic rows are not silently blessed")
eq(#unknown.unclassified, 1, "unknown semantic rows remain visibly unclassified")

for _, entry in ipairs(decorated.entries) do
  entry.expanded = not entry.expanded
  entry.raw = not entry.raw
end
eq(semantic.normalize(decorated).canonical, expected,
  "collapsed expanded and raw presentation normalize identically")

local exchanges = {}
for _, row in ipairs(expected) do
  if row.kind == "exchange" then exchanges[row.exchange_id] = (exchanges[row.exchange_id] or 0) + 1 end
end
eq(exchanges["exchange-1"], 1, "tool result settles the same exchange row")
eq(exchanges["exchange-2"], 1,
  "identical tool calls retain distinct canonical exchange identities")
eq(expected[2].reasoning, "thinking", "reasoning remains nested assistant metadata")
local user_ids = {}
for _, row in ipairs(expected) do
  if row.role == "user" then user_ids[#user_ids + 1] = row.message_id end
end
eq(user_ids[1] == user_ids[2], false,
  "repeated identical user text retains distinct canonical identity")

local delayed = queued_input.submit({ entries = {} }, "delayed", false, "submit-delayed")
eq(#semantic.normalize(delayed).local_rows, 1, "delayed acknowledgement stays a local overlay")
local unrelated, claimed = queued_input.reconcile_echo(
  delayed, { "other-submission" }, "unrelated-same-text", "turn-earlier")
eq(claimed, false, "an unrelated canonical echo cannot claim equal optimistic text")
eq(unrelated.entries[1].message_id, nil)
delayed = select(1, queued_input.reconcile_echo(
  delayed, { "submit-delayed" }, "user-delayed", "turn-delayed"))
eq(#semantic.normalize(delayed).local_rows, 0)
eq(semantic.normalize(delayed).canonical[1].message_id, "user-delayed",
  "causal acknowledgement transfers local overlay to canonical identity")

local queued = queued_input.submit({ entries = {} }, "one", true, "submit-one")
queued = queued_input.submit(queued, "two", true, "submit-two")
local queued_local_id = queued.entries[1].local_id
queued = select(1, queued_input.accept_steered(queued))
eq(queued.entries[1].local_id, queued_local_id, "queue promotion preserves stable local identity")
queued = select(1, queued_input.reconcile_echo(
  queued, { "submit-one", "submit-two" }, "user-queued", "turn-queued"))
eq(queued.entries[1].message_id, "user-queued", "coalesced queue binds through all causal submissions")

local canceled = queued_input.submit(
  { entries = {}, input_value = "draft" }, "restore", true, "submit-restore")
canceled = select(1, queued_input.restore(canceled))
eq(#semantic.normalize(canceled).canonical, 0, "cancellation does not manufacture canonical rows")
eq(canceled.input_value, "restore draft", "cancellation restores optimistic input")

local compact_store = manager.new()
local compact_sequence = 0
local function compact_append(kind, fields)
  compact_sequence = compact_sequence + 1
  local fact = { event_id = "compact-" .. compact_sequence,
    conversation_id = "compact-conversation", kind = kind }
  for key, value in pairs(fields or {}) do fact[key] = value end
  local value, err = compact_store:append(fact)
  if not value then fail(err.code) end
end
compact_append("created")
compact_append("message_started", { message_id = "compact-user", role = "user" })
compact_append("content_chunk_appended", { message_id = "compact-user",
  chunk = { kind = "text", data = "preserved" } })
compact_append("message_completed", { message_id = "compact-user" })
local before_compaction = expected_rows(canonical_projection.conversation(
  compact_store:peek("compact-conversation")))
local compact_context = canonical_projection.context(compact_store:peek("compact-conversation"),
  { provider = "test-provider", model = "test-model" })
compact_append("context_compaction_requested", { request_id = "compact-request",
  provider = "test-provider", model = "test-model", history_cutoff = 1, trigger = "manual",
  epoch_id = compact_context.policy_state.epoch_id, history_id = compact_context.history_id,
  context_watermark = compact_context.watermark })
compact_append("context_compaction_completed", { request_id = "compact-request",
  provider = "test-provider", model = "test-model",
  epoch_id = compact_context.policy_state.epoch_id, history_id = compact_context.history_id,
  checkpoint = { provider = "test-provider", model = "test-model", format = "test.opaque.v1",
    artifact = { opaque = "artifact" } },
  compatibility = { provider = "test-provider", model = "test-model", format = "test.opaque.v1" } })
local after_compaction = canonical_projection.conversation(
  compact_store:peek("compact-conversation"))
eq(expected_rows(after_compaction), before_compaction,
  "real compaction facts preserve transcript projection")
eq(after_compaction.compactions[1].status, "completed")

local function terminal_case(result_before_message)
  local store = manager.new()
  local n = 0
  local function add(kind, fields)
    n = n + 1
    local fact = { event_id = "terminal-" .. n, conversation_id = "terminal", kind = kind }
    for key, value in pairs(fields or {}) do fact[key] = value end
    return store:append(fact)
  end
  assert(add("created")); assert(add("turn_started", { turn_id = "turn", run_id = "run" }))
  assert(add("message_started", { message_id = "assistant", turn_id = "turn", role = "assistant" }))
  assert(add("tool_exchange_started", { exchange_id = "exchange", message_id = "assistant",
    turn_id = "turn", tool_name = "read" }))
  assert(add("tool_call_completed", { exchange_id = "exchange", turn_id = "turn",
    call = { id = "provider-call", name = "read", arguments = {} } }))
  if result_before_message then assert(add("tool_result_recorded", {
    exchange_id = "exchange", turn_id = "turn", result = "done" })) end
  assert(add("message_completed", { message_id = "assistant", turn_id = "turn" }))
  if not result_before_message then assert(add("tool_result_recorded", {
    exchange_id = "exchange", turn_id = "turn", result = "done" })) end
  assert(add("turn_completed", { turn_id = "turn", run_id = "run" }))
  return expected_rows(canonical_projection.conversation(store:peek("terminal")))
end
eq(terminal_case(true), terminal_case(false),
  "manager-accepted tool result placement around message completion converges")

local rejected_store = manager.new()
local function rejected(fact) return rejected_store:append(fact) end
assert(rejected({ event_id = "r1", conversation_id = "rejected", kind = "created" }))
assert(rejected({ event_id = "r2", conversation_id = "rejected", kind = "turn_started",
  turn_id = "turn", run_id = "run" }))
assert(rejected({ event_id = "r3", conversation_id = "rejected", kind = "message_started",
  message_id = "assistant", turn_id = "turn", role = "assistant" }))
local value, boundary = rejected({ event_id = "r4", conversation_id = "rejected",
  kind = "turn_completed", turn_id = "turn", run_id = "run" })
eq(value, nil); eq(boundary.code, "open_message_at_turn_terminal",
  "turn result before message terminal is rejected by manager contract")

do
  local model_context = require("libs.model-context")
  local live_context = require("libs.agentic-loop.conversation_projection").new()
  local store = manager.new()
  local id, sequence, facts = "batch", 0, {}
  local controller = require("frontend.chat.controller")
  tui = { now_ms = function() return 0 end }
  local reduce = controller.build()
  local handlers = setmetatable({}, { __index = function(_, kind)
    return function(msg, state)
      msg.kind = kind
      return reduce(msg, state)
    end
  end })
  local activate = { kind = "conversation.active.changed", conversation_id = id }
  local live_state = handlers[activate.kind](activate, require("frontend.chat.state").new())
  local function tools(state)
    local out = {}
    for _, entry in ipairs(state.entries) do
      if entry.kind == "tool_call" then out[entry.id] = entry end
    end
    return out
  end
  local function add(kind, fields)
    sequence = sequence + 1
    local fact = { kind = kind, conversation_id = id, event_id = "batch-" .. sequence }
    for k, v in pairs(fields or {}) do fact[k] = v end
    local conversation, err, _, recorded = store:append(fact)
    assert(conversation, err and err.code)
    facts[#facts + 1] = recorded
    local accepted = { kind = "conversation.fact.recorded", event = recorded }
    live_state = handlers[accepted.kind](accepted, live_state)
    assert(not live_context:apply_recorded(recorded, id))
    local delta = { kind = "conversation.projection.delta", conversation_id = id,
      sequence = recorded.sequence, change = canonical_projection.wire_change(store:peek(id), recorded) }
    local function no_text(message)
      if message and message.tool_text_ref then
        assert(message.content == nil and message.text == nil and message.display_text == nil)
      end
    end
    no_text(delta.change.message)
    for _, message in ipairs(delta.change.context_messages or {}) do no_text(message) end
    for _, message in ipairs(delta.change.context_message_updates or {}) do no_text(message) end
    live_state = handlers[delta.kind](delta, live_state)
    assert(live_context:apply_delta(delta))
    return delta.change
  end
  add("created")
  add("message_started", { message_id = "assistant", role = "assistant" })
  local ids, inputs, retained = { "success", "error", "third", "fourth", "empty" }, {}, {}
  for i, name in ipairs(ids) do
    add("tool_exchange_started", { exchange_id = name, message_id = "assistant", tool_name = "read" })
    add("tool_call_completed", { exchange_id = name, call = { id = "call-" .. name, name = "read", arguments = {} } })
    local prefix = name == "error" and "[tool error] " or ""
    local raw = name == "empty" and "" or string.rep(tostring(i), model_context.ITEM_LIMIT + 1000)
    local body, size = model_context.prepare_text(prefix .. raw)
    inputs[i] = { value = body, original_size = size, output_path = "fixture/" .. name }
    retained[i] = body:sub(#prefix + 1)
  end
  add("message_completed", { message_id = "assistant" })
  local expected_contents = model_context.project_tool_contents(inputs)
  assert(expected_contents[1]:find("Full output: fixture/success", 1, true) and #expected_contents[1] < model_context.ITEM_LIMIT)
  for i = #ids, 1, -1 do
    local name = ids[i]
    add("message_started", { message_id = name, role = "tool", tool_call_id = "call-" .. name })
    local fact = { exchange_id = name, allocation = "continuation", output_path = inputs[i].output_path,
      original_size = inputs[i].original_size }
    if name == "error" then
      fact.error, fact.error_format, fact.completion_delivery = retained[i], "prefixed", "async"
      add("tool_error_recorded", fact)
    else
      fact.result = retained[i]
      add("tool_result_recorded", fact)
    end
    local change = add("message_completed", { message_id = name })
    assert(change.message.content == nil and (change.message.tool_text_ref == true) == (i == 1),
      "only a ready tool delta references the body")
    if i > 1 then
      for _, entry in pairs(tools(live_state)) do
        assert(entry.output == nil, "no provisional tool completions")
      end
    end
  end

  local conversation = store:peek(id)
  local provider = canonical_projection.context(conversation)
  local reopening = reopened(facts)
  reopening.active_conversation_id = id
  local restored = require("frontend.chat.conversation").show_saved(require("frontend.chat.state").new(), reopening)
  local seen, replayed = tools(live_state), tools(restored)
  for i, name in ipairs(ids) do
    local position = #ids + 2 - i
    assert(provider.messages[position].content == expected_contents[i])
    assert(live_context:history()[position].content == expected_contents[i], "late body updates its ordered history slot")
    assert(canonical_projection.tool_result_text(conversation, "call-" .. name) == expected_contents[i])
    assert(seen[name].output == expected_contents[i] and replayed[name].output == expected_contents[i], name)
    assert(seen[name].error == (name == "error"))
  end
  assert(seen.error.completion_delivery == "async" and seen.empty.output == "")

  add("message_started", { message_id = "local-assistant", role = "assistant" })
  add("tool_exchange_started", { exchange_id = "local", message_id = "local-assistant", tool_name = "read" })
  add("tool_call_completed", { exchange_id = "local", call = { id = "local-call", name = "read", arguments = {} } })
  add("message_completed", { message_id = "local-assistant" })
  local local_value = { summary = "local tool value" }
  add("tool_result_recorded", { exchange_id = "local", result = local_value })
  add("message_started", { message_id = "local-message", role = "tool", tool_call_id = "local-call" })
  local change = add("message_completed", { message_id = "local-message" })
  eq(tools(live_state)["local"].output, local_value, "local tool transcript retains its typed result")
  eq(change.message.content, local_value, "ordered local history retains its typed result")
end

print("semantic_projection_oracle_test: all assertions passed")
