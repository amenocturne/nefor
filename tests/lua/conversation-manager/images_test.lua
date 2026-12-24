-- Images that a tool reads. A session file has the bytes once, in the answer of
-- the action that read them; the conversation's facts only name them.
local T = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua")
local runtime = require("libs.conversation-manager.runtime")
local eq = T.eq

-- One nefor after another on the same session: `rows` is what the file has.
local function open(rows, engine)
  local bus = T.bus()
  bus.ids = engine
  bus.actor.read_old(rows or {}, #(rows or {}))
  eq(#bus.said, 0)
  bus.send({ kind = "sessions.session_start", session_id = "s", producer_id = engine, request_id = engine }, "sessions")

  -- The bytes that the conversation has for a call.
  function bus.image(call)
    local result = bus.state("c").exchange_by_id[call].result
    return result and result.data
  end

  -- A turn in which the model calls the tool once for each of `calls`.
  function bus.turn(id, calls)
    bus.turn_id = id
    bus.add("c", "turn_started", { turn_id = id, run_id = "run" })
    bus.add("c", "message_started", { turn_id = id, run_id = "run", message_id = "calls of " .. id, role = "assistant" })
    for _, call in ipairs(calls) do
      bus.add("c", "tool_exchange_started", { exchange_id = call, message_id = "calls of " .. id })
      bus.add("c", "tool_call_completed", { exchange_id = call, call = { id = call, name = "read_image", arguments = {} } })
    end
    bus.add("c", "message_completed", { message_id = "calls of " .. id })
  end

  -- The tool gate passes a read_image call on; basic-tools asks the executor.
  function bus.ask_for(call, id)
    bus.send({ kind = "basic-tools.tool.invoke", name = "read_image", id = id, caller_id = "gate:" .. id,
      invocation = { capability_id = "gate:" .. id, conversation_id = "c", turn_id = bus.turn_id, run_id = "run", tool_call_id = call } },
      "tool-gate")
    bus.send({ kind = "action.request", operation = "read_image", image_reference = true, id = id, executor = "actions" },
      "basic-tools")
  end

  -- The bytes, and the name that both tools give them on the way back.
  function bus.read(id, name, data)
    local image = { type = "media", media_type = "image/png", filename = "same.png", data = data }
    bus.send({ kind = "action.result", id = id, caller = "basic-tools", image_occurrence = name, output = image }, "actions")
    image.data, image.occurrence = nil, name
    bus.send({ kind = "tool.result", name = "read_image", id = id, output = image }, "basic-tools")
    bus.send({ kind = "tool.result", name = "read_image", id = "gate:" .. id, output = image }, "tool-gate")
    return image
  end

  function bus.record(call, image, event_id)
    local count = #bus.said + 1
    bus.send { kind = "conversation.fact.append", fact = { kind = "tool_result_recorded", event_id = event_id or "image:" .. call,
      conversation_id = "c", turn_id = bus.turn_id, run_id = "run", exchange_id = call, result = image } }
    return bus.said[count]
  end

  function bus.settle(call, id, name, data)
    bus.ask_for(call, id)
    local reply = bus.record(call, bus.read(id, name, data))
    eq({ reply.kind, reply.code }, { "conversation.fact.recorded" })
    eq({ reply.event.result.occurrence, reply.event.result.data }, { name })
    eq(bus.image(call), data)
  end

  return bus
end

local function session()
  local bus = open(nil, "first")
  bus.create("c")
  bus.turn("first turn", { "one", "two" })
  return bus
end

-- Two images with the same file name. Each belongs to the call that read it.
do
  local bus = session()
  bus.ask_for("one", "1")
  bus.ask_for("two", "2")
  local one, two = bus.read("1", "image one", "YQ=="), bus.read("2", "image two", "Yg==")
  local reply = bus.record("one", two)
  eq({ reply.kind, reply.code }, { "conversation.fact.rejected", "image_exchange_mismatch" })
  eq(bus.image("one"), nil)
  reply = bus.record("one", one)
  eq({ reply.kind, bus.image("one") }, { "conversation.fact.recorded", "YQ==" })
  one.occurrence = "never read"
  eq(bus.record("two", one).code, "missing_image_occurrence")
  assert(runtime.validate_import(bus.rows))
  eq(open(bus.rows, "next").image("one"), "YQ==")
end

-- Nefor stopped while the second image was being read. The next one counts its
-- ids from the start again, and the images of both are there when a third opens the
-- session.
do
  local first = session()
  first.settle("one", "1", "image one", "YQ==")
  first.ask_for("two", "2")
  local second = open(first.rows, "second")
  eq(second.image("one"), "YQ==")
  second.turn("second turn", { "three" })
  second.settle("three", "2", "image two", "Yg==")
  second.read("2", "image one", "Yw==")
  eq({ second.image("one"), second.image("three") }, { "YQ==", "Yg==" }, "an image keeps its name")

  local saved = table.move(second.rows, 1, #second.rows, #first.rows + 1, first.rows)
  assert(not runtime.validate_import(saved), "two images have one name")
  for _ = 1, 3 do table.remove(saved) end
  assert(runtime.validate_import(saved))
  local third = open(saved, "third")
  eq({ third.image("one"), third.image("three") }, { "YQ==", "Yg==" })

  for i, row in ipairs(saved) do
    if row.payload:find('"action.result"', 1, true) and row.payload:find('"image two"', 1, true) then table.remove(saved, i) end
  end
  local ok, why = runtime.validate_import(saved)
  assert(not ok and why:find("missing_image_occurrence", 1, true), "the file has lost the bytes")
end

-- Nefor stopped between the request to record an image and the answer.
do
  local first = session()
  first.ask_for("one", "1")
  local image = first.read("1", "image one", "YQ==")
  local before = #first.rows
  first.record("one", image)
  local saved = table.move(first.rows, 1, before + 1, 1, {})
  local second = open(saved, "second")
  eq(second.image("one"), nil)
  second.turn("second turn", { "again" })
  second.settle("again", "1", "image again", "Yg==")
  table.move(second.rows, 1, #second.rows, #saved + 1, saved)
  assert(runtime.validate_import(saved))
  eq(open(saved, "third").image("again"), "Yg==")
end
