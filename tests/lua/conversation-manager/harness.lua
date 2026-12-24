-- One conversation to write to and read back.
local manager = require("libs.conversation-manager")
local projection = require("libs.conversation-manager.projection")
local domain, json = manager.domain, nefor.json

local T = { manager = manager, domain = domain, projection = projection }

local function show(value)
  return type(value) == "table" and json.encode(value) or tostring(value)
end

-- Not domain.equal, because these tests test that too.
local function same(a, b)
  if type(a) ~= "table" or type(b) ~= "table" then return a == b end
  for key, value in pairs(a) do if not same(value, b[key]) then return false end end
  for key in pairs(b) do if a[key] == nil then return false end end
  return true
end

function T.eq(actual, expected, what)
  if not same(actual, expected) then
    error((what and what .. ": " or "") .. "expected " .. show(expected) .. ", got " .. show(actual), 2)
  end
end

local function merged(base, fields)
  for key, value in pairs(fields or {}) do base[key] = value end
  return base
end

-- A conversation `id` in `store`, a new one by default. Every fact gets an event
-- id of its own unless the test gives one. `heard` is called with what was recorded.
function T.chat(id, store, heard)
  id = id or "c"
  local chat = { id = id, store = store or manager.new(), events = {} }
  local count = 0

  local function fact(kind, fields)
    count = count + 1
    return merged({ kind = kind, conversation_id = id, event_id = id .. ":" .. count }, domain.copy(fields or {}))
  end

  function chat.add(kind, fields)
    local conversation, err, duplicate, event = chat.store:append(fact(kind, fields))
    if not conversation then error(kind .. " was refused: " .. err.code, 2) end
    if not duplicate then
      chat.events[#chat.events + 1] = event
      if heard then heard(event, chat.store) end
    end
    return conversation, event
  end

  -- A refused fact leaves nothing behind.
  function chat.refuses(code, kind, fields)
    local before = domain.copy(chat.state())
    local conversation, err = chat.store:append(fact(kind, fields))
    if conversation then error(kind .. " was taken, expected " .. code, 2) end
    T.eq({ err.code, type(err.context) }, { code, "table" }, kind)
    T.eq(chat.state(), before, kind .. " was refused and still changed the conversation")
  end

  function chat.message(message_id, role, text, fields)
    chat.add("message_started", merged({ message_id = message_id, role = role }, fields))
    if text then chat.add("content_chunk_appended", { message_id = message_id, chunk = { kind = "text", data = text } }) end
    chat.add("message_completed", { message_id = message_id })
  end

  -- The assistant message `message_id` is open; it calls a tool.
  function chat.call(message_id, call_id, name, arguments)
    chat.add("tool_exchange_started", { message_id = message_id, exchange_id = "x:" .. call_id, tool_call_id = call_id })
    chat.add("tool_call_completed", { exchange_id = "x:" .. call_id,
      call = { id = call_id, name = name or "read", arguments = arguments or {} } })
  end

  function chat.rewind(message_id, fields)
    return chat.add("rewind_committed", merged({ target_history_id = message_id, expected_head = chat.state().head }, fields))
  end

  -- A compaction of the first `cutoff` messages, by the conversation's model.
  function chat.compaction(request_id, cutoff, fields)
    local c = chat.state()
    return merged({ request_id = request_id, history_cutoff = cutoff, provider = "p", model = "m", trigger = "manual",
      epoch_id = domain.policy_state(c).epoch_id, history_id = c.head, context_watermark = c.last_sequence }, fields)
  end

  function chat.compact(request_id, cutoff, fields)
    local request = chat.compaction(request_id, cutoff, fields)
    chat.add("context_compaction_requested", request)
    return request
  end

  function chat.compacted(request, checkpoint)
    checkpoint = checkpoint or { provider = request.provider, model = request.model, format = "test",
      artifact = { data = request.request_id } }
    return merged({ checkpoint = checkpoint }, request)
  end

  function chat.failed(request)
    return merged({ error = { code = "compaction_interrupted", message = "cancelled" } }, request)
  end

  function chat.state() return chat.store:peek(id) end
  function chat.context(options) return chat.store:context(id, options) end

  -- What was recorded, written to a file and read again, gives this conversation.
  function chat.reopens()
    local saved = manager.new()
    for _, event in ipairs(json.decode(json.encode(chat.events))) do
      local conversation, err = saved:apply_recorded(event)
      if not conversation then error("the saved " .. event.kind .. " was refused: " .. err.code, 2) end
    end
    T.eq(saved:peek(id), chat.state(), "the reopened conversation is different")
    return saved
  end

  chat.add("created", { provenance = { surface = "lead", provider = "p", model = "m" } })
  return chat
end

-- A message on the bus, as an actor gets it and a session file keeps it.
function T.row(body, from)
  return { origin = "step", payload = json.encode { type = "event", from = from or "mag", ts = "at", body = body } }
end

-- The manager on a bus of its own. `said` is what it published; `rows` is
-- everything that was sent, as a session file keeps it.
function T.bus(options)
  local store = manager.new()
  local bus = { said = {}, rows = {}, store = store }
  bus.actor = require("libs.conversation-manager.runtime").build(merged({
    store = store, now = function() return "at" end,
    emit = function(payload)
      bus.rows[#bus.rows + 1] = { origin = "step", payload = payload }
      bus.said[#bus.said + 1] = json.decode(payload).body
    end,
  }, options))

  -- The last message that `body` led to. The manager hears itself too.
  function bus.send(body, from)
    local count, next_row = #bus.said, #bus.rows + 1
    bus.rows[next_row] = T.row(body, from)
    while next_row <= #bus.rows do
      bus.actor.receive_msg(bus.rows[next_row])
      next_row = next_row + 1
    end
    if #bus.said > count then return bus.said[#bus.said] end
  end

  function bus.state(id) return store:peek(id) end

  -- What everybody hears of a recorded fact. A second manager of the same session needs
  -- `bus.ids`, or its facts would have the ids of the first one's.
  function bus.add(id, kind, fields, image_append_id)
    local count = #bus.said + 1
    bus.send { kind = "conversation.fact.append", image_append_id = image_append_id, fact = merged({
      kind = kind, conversation_id = id, event_id = (bus.ids or id) .. ":" .. count }, domain.copy(fields or {})) }
    local recorded = bus.said[count]
    if recorded.kind ~= "conversation.fact.recorded" then error(kind .. " was refused: " .. tostring(recorded.code), 2) end
    T.eq(#bus.said, count, "a fact is told once")
    return recorded
  end

  function bus.create(id, provenance)
    return bus.add(id, "created", { provenance = provenance or { surface = "lead", provider = "p", model = "m" } })
  end

  function bus.message(id, message_id, role, text, fields)
    bus.add(id, "message_started", merged({ message_id = message_id, role = role }, fields))
    bus.add(id, "content_chunk_appended", { message_id = message_id, chunk = { kind = "text", data = text } })
    return bus.add(id, "message_completed", { message_id = message_id })
  end

  function bus.ask(id, fields)
    return bus.send(merged({ kind = "conversation.context.request", request_id = "read", conversation_id = id }, fields))
  end

  return bus
end

function T.texts(messages)
  local out = {}
  for _, message in ipairs(messages) do out[#out + 1] = message.content end
  return out
end

return T
