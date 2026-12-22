-- A conversation reopens as it was, whichever way its file writes positions.
local manager = require("libs.conversation-manager")
local projection = require("libs.conversation-manager.projection")
local json = nefor.json
local equal = manager.domain.equal

local function reopen(events)
  local store = manager.new()
  for i, event in ipairs(events) do
    local ok, err = store:apply_recorded(json.decode(json.encode(event)))
    assert(ok, ("row %d (%s): %s"):format(i, event.kind, err and err.code))
  end
  return store
end

-- A session saved by 0.4: two prompts, a rewind to the second, its replacement
-- and a rewind to the first. The rewinds were asked for twice.
do
  local events = {}
  local function row(kind, fields)
    fields.kind, fields.conversation_id = kind, "c"
    fields.event_id, fields.sequence = fields.event_id or "e" .. #events + 1, #events + 1
    events[#events + 1] = fields
    return fields
  end
  local function message(id, role, at)
    row("message_started", { message_id = id, role = role, history_id = at })
    row("content_chunk_appended", { message_id = id, chunk = { kind = "text", data = id } })
    row("message_completed", { message_id = id })
  end
  row("created", { provenance = { surface = "lead" } })
  message("first", "user", { 1 })
  message("answer", "assistant", { 1, 1 })
  message("second", "user", { 1, 1, 1 })
  local back = row("rewind_committed", { target_history_id = { 1, 1, 1 }, expected_head = { 1, 1, 1 } })
  message("instead", "user", { 1, 1, 2 })
  local again = row("rewind_committed", { target_history_id = { 1 }, expected_head = { 1, 1, 2 } })
  events[#events + 1], events[#events + 2] = back, again
  message("restart", "user", { 2 })
  -- The two repeated rows took no sequence of their own.
  for i = #events - 2, #events do events[i].sequence = events[i].sequence - 2 end

  local store = reopen(events)
  local c = store:peek("c")
  local parents = {}
  for _, m in ipairs(c.messages) do parents[#parents + 1] = m.parent .. ">" .. m.id end
  assert(table.concat(parents, " ") == ">first first>answer answer>second answer>instead >restart", table.concat(parents, " "))
  assert(c.head == "restart")
  local messages = projection.context(c).messages
  assert(#messages == 1 and messages[1].id == "restart")
  assert(store:append { kind = "rewind_committed", event_id = "more", conversation_id = "c",
    target_history_id = "restart", expected_head = "restart" })
end

-- Random sessions: rewinds to any prompt, rewinds of rewinds, compactions and
-- notices on either side of them, and requests that come late or twice.
local function session(seed)
  local state = seed
  local function random(n)
    state = (state * 1103515245 + 12345) % 2147483648
    return state // 65536 % n + 1
  end
  local store, saved, heads, n = manager.new(), {}, { "" }, 0
  local function add(kind, fields)
    n = n + 1
    fields.kind, fields.conversation_id = kind, "c"
    fields.event_id = fields.event_id or "e" .. n
    local c, err, _, event = store:append(fields)
    if c then
      saved[#saved + 1] = event
      if c.head ~= heads[#heads] then heads[#heads + 1] = c.head end
    end
    return c, err
  end
  local function message(role)
    local id = role .. n
    add("message_started", { message_id = id, role = role })
    add("content_chunk_appended", { message_id = id, chunk = { kind = "text", data = id } })
    if random(9) > 1 then add("message_completed", { message_id = id }) else add("message_interrupted", { message_id = id }) end
  end
  local function binding(fields)
    local c = store:peek("c")
    fields.provider, fields.model, fields.epoch_id = "p", "m", manager.domain.policy_state(c).epoch_id
    fields.history_id = random(5) == 1 and heads[random(#heads)] or c.head
    return fields
  end
  local function finish_compaction()
    local op = manager.domain.pending_compaction(store:peek("c"))
    if op then add("context_compaction_completed", { request_id = op.request_id, provider = "p", model = "m",
      epoch_id = op.epoch_id, history_id = op.history_id, compatibility = { provider = "p", model = "m", format = "f" },
      checkpoint = { provider = "p", model = "m", format = "f", artifact = {} } }) end
  end
  local refused = {}
  local function refuse(err) if err then refused[err.code] = (refused[err.code] or 0) + 1 end end
  add("created", { provenance = { surface = "lead", provider = "p", model = "m" } })
  for _ = 1, 60 do
    if random(3) == 1 then finish_compaction() end
    local c, roll = store:peek("c"), random(9)
    if roll <= 3 then message("user"); message("assistant")
    elseif roll <= 6 then
      local target = c.messages[random(math.max(#c.messages, 1))]
      local request = { event_id = "rewind" .. n, target_history_id = target and target.id,
        expected_head = random(5) == 1 and heads[random(#heads)] or c.head }
      local _, err = add("rewind_committed", request)
      refuse(err)
      if random(3) == 1 then add("rewind_committed", { event_id = request.event_id,
        target_history_id = request.target_history_id, expected_head = request.expected_head }) end
    elseif roll <= 8 then
      local _, err = add("context_compaction_requested", binding { request_id = "compact" .. n, trigger = "manual",
        history_cutoff = random(#manager.domain.context_messages(c) + 1) - 1, context_watermark = c.last_sequence })
      refuse(err)
    else
      add("context_notice_appended", binding { notice_id = "notice" .. n, message_id = "notice" .. n, text = "nearly full",
        expected_watermark = c.last_sequence, milestone_percent = 80, measured_percent = 81, total_tokens = 81, regular_window = 100 })
    end
  end
  return store, saved, refused
end

-- The same rows with positions as 0.4 wrote them.
local function as_lists(store, events)
  local lists, following = { [""] = {} }, {}
  for _, message in ipairs(store:peek("c").messages) do
    local list = { table.unpack(lists[message.parent]) }
    following[message.parent] = (following[message.parent] or 0) + 1
    list[#list + 1] = following[message.parent]
    lists[message.id] = list
  end
  local rows = json.decode(json.encode(events))
  for _, event in ipairs(rows) do
    if event.kind == "message_started" then event.history_id = lists[event.message_id] end
    for _, field in ipairs { "history_id", "target_history_id", "expected_head" } do
      if type(event[field]) == "string" then event[field] = lists[event[field]] end
    end
  end
  return rows
end

local rewinds, refusals = 0, {}
for seed = 1, 30 do
  local store, saved, refused = session(seed)
  for code in pairs(refused) do refusals[code] = true end
  for _, event in ipairs(saved) do if event.kind == "rewind_committed" then rewinds = rewinds + 1 end end
  local live = store:peek("c")
  for form, rows in pairs { ids = saved, lists = as_lists(store, saved) } do
    local reopened = reopen(rows):peek("c")
    assert(equal(reopened, live), ("session %d saved with %s reopens differently"):format(seed, form))
    assert(equal(projection.context(reopened), projection.context(live)))
  end
end
assert(rewinds > 100, "the sessions rewind too rarely: " .. rewinds)
for _, code in ipairs { "stale_rewind_target", "invalid_rewind_target", "stale_compaction_binding" } do
  assert(refusals[code], "no session was refused with " .. code)
end
