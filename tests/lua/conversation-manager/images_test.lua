-- Images. A session file has the bytes of each once, in the row that brought it; the facts
-- of the conversation only say which image it was.
local T = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua")
local runtime = require("libs.conversation-manager.runtime")
local eq = T.eq

-- One nefor after another on the same session: `rows` is what the file has.
local function open(rows, engine)
  local bus = T.bus()
  bus.ids = engine
  bus.actor.read_old(rows or {})
  eq(#bus.said, 0)
  bus.rows = table.move(rows or {}, 1, #(rows or {}), 1, {})
  bus.send({ kind = "sessions.session_start", session_id = "s", producer_id = engine }, "sessions")

  -- A turn in which the model calls a tool once for each of `calls`.
  function bus.turn(id, calls)
    bus.add("c", "turn_started", { turn_id = id })
    bus.add("c", "message_started", { turn_id = id, message_id = "calls of " .. id, role = "assistant" })
    for _, call in ipairs(calls) do
      bus.add("c", "tool_exchange_started", { exchange_id = call, message_id = "calls of " .. id })
      bus.add("c", "tool_call_completed", { exchange_id = call, call = { id = call, name = "read_image", arguments = {} } })
    end
    bus.add("c", "message_completed", { message_id = "calls of " .. id })
  end

  -- A tool reads an image from a file, and gets it back under this name.
  function bus.read(name, data)
    bus.send({ kind = "action.result", id = "1", caller = "basic-tools", image_occurrence = name,
      output = { type = "media", media_type = "image/png", filename = "same.png", data = data } }, "actions")
    return { type = "media", media_type = "image/png", filename = "same.png", occurrence = name }
  end

  function bus.record(call, image)
    return bus.send { kind = "conversation.fact.append", fact = { kind = "tool_result_recorded", event_id = "image:" .. call,
      conversation_id = "c", exchange_id = call, result = image } }
  end

  -- The bytes that the conversation has for a call.
  function bus.image(call)
    local result = bus.state("c").exchange_by_id[call].result
    return result and result.data
  end

  return bus
end

local function session()
  local bus = open(nil, "first")
  bus.create("c")
  bus.turn("first turn", { "one", "two", "three" })
  return bus
end

local function times(rows, text)
  local count = 0
  for _, row in ipairs(rows) do count = count + select(2, row.payload:gsub(text, "")) end
  return count
end

-- Two files with one name, and an image that a tool returned itself.
do
  local bus = session()
  local one, two = bus.read("image one", "Ynl0ZXMgMQ"), bus.read("image two", "Ynl0ZXMgMg")
  eq(bus.record("two", two).event.result, two)
  eq(bus.record("one", one).event.result, one)
  local itself = { type = "media", media_type = "image/png", filename = "made.png", data = "Ynl0ZXMgMw" }
  eq(bus.record("three", itself).event.result, { type = "media", media_type = "image/png", filename = "made.png" })
  for _, nefor in ipairs { bus, open(bus.rows, "next") } do
    eq({ nefor.image("one"), nefor.image("two"), nefor.image("three") }, { "Ynl0ZXMgMQ", "Ynl0ZXMgMg", "Ynl0ZXMgMw" })
  end
  for _, bytes in ipairs { "Ynl0ZXMgMQ", "Ynl0ZXMgMg", "Ynl0ZXMgMw" } do eq(times(bus.rows, bytes), 1) end
  assert(runtime.validate_import(bus.rows))
end

-- A request to record an image was refused, and then came again with another one.
do
  local bus = session()
  local function image(data) return { type = "media", media_type = "image/png", data = data } end
  eq(bus.record("no call", image("cmVmdXNlZA")).code, "exchange_not_found")
  bus.send { kind = "conversation.fact.append", fact = { kind = "tool_result_recorded", event_id = "image:no call",
    conversation_id = "c", exchange_id = "one", result = image("dGFrZW4") } }
  eq({ bus.image("one"), open(bus.rows, "next").image("one") }, { "dGFrZW4", "dGFrZW4" })

  -- An image can also be in a message.
  bus.add("c", "message_started", { message_id = "shown", role = "user" })
  local recorded = bus.add("c", "content_chunk_appended", { message_id = "shown", chunk = { kind = "structured", data = image("c2hvd24") } })
  eq(recorded.event.chunk.data.data, nil)
  bus.add("c", "message_completed", { message_id = "shown" })
  for _, nefor in ipairs { bus, open(bus.rows, "next") } do
    for _, message in ipairs(nefor.store:context("c").messages) do
      if message.id == "shown" then eq(message.content.data, "c2hvd24") end
    end
  end
end

-- An image of which nobody has the bytes.
do
  local bus = session()
  local one = bus.read("image one", "YQ==")
  one.occurrence = "never read"
  eq(bus.record("one", one).code, "missing_image_occurrence")
  eq(bus.record("one", bus.read("image two", "Yg==")).kind, "conversation.fact.recorded")
  assert(runtime.validate_import(bus.rows))
  local lost = {}
  for _, row in ipairs(bus.rows) do
    if not row.payload:find("Yg==", 1, true) then lost[#lost + 1] = row end
  end
  local ok, why = runtime.validate_import(lost)
  assert(not ok and why:find("missing_image_occurrence", 1, true), why)
end

-- Nefor stopped between the request to record an image and the answer. The next one goes
-- on, and a third has the images of both.
do
  local first = session()
  first.record("one", first.read("image one", "YQ=="))
  first.record("two", first.read("image two", "Yg=="))
  local saved = table.move(first.rows, 1, #first.rows - 1, 1, {})
  local second = open(saved, "second")
  eq({ second.image("one"), second.image("two") }, { "YQ==" })
  second.turn("second turn", { "again" })
  second.record("again", second.read("image again", "Yw=="))
  assert(runtime.validate_import(second.rows))
  local third = open(second.rows, "third")
  eq({ third.image("one"), third.image("again") }, { "YQ==", "Yw==" })
end
