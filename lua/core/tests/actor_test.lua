local json = nefor.json
local event = require("core.event")

-- What is installed stays so for as long as the module is loaded.
local function fresh_actors()
  package.loaded["core.actor"] = nil
  return require("core.actor")
end

local function assert_eq(actual, expected, msg)
  if actual ~= expected then
    error(string.format(
      "assertion failed: %s\n  expected: %s\n  actual:   %s",
      msg or "values differ",
      tostring(expected),
      tostring(actual)), 2)
  end
end

local function assert_true(cond, msg)
  if not cond then
    error("assertion failed: " .. (msg or "condition was false"), 2)
  end
end

do
  local evt = event.decode({
    payload = json.encode({ type = "event", body = { kind = "tool.result", id = "x" } }),
  })
  assert_eq(evt.kind, "tool.result", "decoded kind")
  assert_eq(evt.body.id, "x", "decoded body preserved")
end

do
  local evt = event.decode({
    payload = json.encode({ type = "event", body = "not a body" }),
  })
  assert_eq(evt, nil, "non-table body rejected")
end

do
  local evt = event.decode({
    payload = json.encode({ type = "event", body = { id = "missing kind" } }),
  })
  assert_eq(evt, nil, "missing body.kind rejected")
end

do
  local actor, previous_bus = fresh_actors(), nefor.bus
  local deliver
  local function on_entry(handler, start)
    assert_eq(start, 1)
    deliver = handler
    return 1
  end
  nefor.bus = { on_entry = on_entry, on_event = error }
  local seen = {}
  actor.install({ { payload = "saved" } })
  actor.spawn { name = "history", read_old = function(rows, count)
    assert_eq(count, 1)
    seen[#seen + 1] = rows[1].payload .. rows[2].payload
  end, receive_msg = function(entry) seen[#seen + 1] = entry.payload end }
  deliver({ payload = "prefix" }, 1)
  deliver({ payload = "new" }, 2)
  assert_eq(table.concat(seen, ","), "savedprefix,new")
  nefor.bus = previous_bus
end

-- Each actor gets the handle and callbacks of its own process.
do
  local actor = fresh_actors()
  local previous_spawn, previous_bus = nefor.spawn, nefor.bus
  local children, subscriptions = {}, 0
  local function spawn(options)
    if options.command[1] == "missing" then return nil, "missing program" end
    local child = { options = options }
    children[#children + 1] = child
    return child
  end
  nefor.spawn = spawn
  local function on_entry() subscriptions = subscriptions + 1; return 0 end
  nefor.bus = { on_entry = on_entry, on_event = error }
  actor.install()
  local function start(name)
    local spec = { name = name, command = { "/bin/cat" }, receive_msg = function() end }
    spec.on_stdout = function(line) spec.line = line end
    spec.on_stderr = function(line) spec.err = line end
    spec.on_exit = function(code) spec.code = code end
    actor.spawn(spec)
    return spec
  end
  local first, second = start("first"), start("second")
  assert_eq(first.child, children[1])
  assert_eq(second.child, children[2])
  assert_eq(first.child.options.command[1], "/bin/cat")
  first.child.options.on_stdout(" not json ")
  second.child.options.on_stdout("{}")
  first.child.options.on_stderr("diagnostic")
  second.child.options.on_exit(3)
  assert_eq(first.line, " not json ")
  assert_eq(second.line, "{}")
  assert_eq(first.err, "diagnostic")
  assert_eq(second.code, 3)
  local ok, err = pcall(actor.spawn, { name = "missing", command = { "missing" },
    receive_msg = function() end, on_stdout = function() end })
  assert_true(not ok and tostring(err):find("missing program", 1, true))
  assert_eq(#actor.actors, 2)
  assert_eq(subscriptions, 2, "failed starts do not subscribe")
  nefor.spawn, nefor.bus = previous_spawn, previous_bus
end

-- When an actor raises, whoever asked it hears that the request has failed, and the error goes on.
do
  local actor, previous_bus, previous_send = fresh_actors(), nefor.bus, nefor.engine.send
  local deliver, said
  local function on_entry(handler) deliver = handler; return 0 end
  nefor.bus = { on_entry = on_entry, on_event = error }
  local function capture(payload) said = json.decode(payload) end
  nefor.engine.send = capture
  actor.install()
  actor.spawn { name = "clumsy", receive_msg = function(entry)
    if not entry.payload:find("harmless", 1, true) then error("it stumbles") end
  end }
  local function answer_to(body)
    said = nil
    local ok, raised = pcall(deliver, { payload = json.encode { type = "event", from = "asker", body = body } })
    assert_eq(ok, false)
    assert_true(tostring(raised):find("it stumbles", 1, true))
    return said and said.body
  end
  local function check_told(text)
    assert_true(text:find("^clumsy has a bug in its Lua code: .*:%d+: it stumbles$"), text)
  end

  for _, kind in ipairs { "clumsy.tool.prepare", "clumsy.tool.invoke", "clumsy.file.execute" } do
    local result = assert(answer_to { kind = kind, id = "call" })
    assert_eq(result.kind .. " " .. result.id, "tool.result call")
    check_told(result.error)
  end
  for _, kind in ipairs { "conversation.provider.invoke", "conversation.provider.compact" } do
    local failed = assert(answer_to { kind = kind, provider = "clumsy", request_id = "r", conversation_id = "c" })
    assert_eq(failed.kind .. " " .. failed.event, "conversation.provider.event failed")
    assert_eq(failed.request_id .. failed.conversation_id .. failed.provider, "rcclumsy")
    assert_eq(failed.error.message, failed.message)
    check_told(failed.message)
  end
  local prepared = assert(answer_to { kind = "conversation.compaction.prepare.request", provider = "clumsy", request_id = "p" })
  assert_eq(prepared.kind .. prepared.request_id, "conversation.compaction.preparedp")
  check_told(prepared.outcome.error.message)
  local result = assert(answer_to { kind = "action.request", executor = "clumsy", id = "a" })
  assert_eq(result.kind .. " " .. result.id .. " " .. result.caller, "action.result a asker")
  check_told(result.error)

  -- Others are asked, or nobody is.
  assert_eq(answer_to { kind = "another.tool.invoke", id = "call" }, nil)
  assert_eq(answer_to { kind = "conversation.provider.invoke", provider = "another", request_id = "r" }, nil)
  assert_eq(answer_to { kind = "action.request", executor = "another", id = "a" }, nil)
  assert_eq(answer_to { kind = "sessions.session_start" }, nil)
  deliver { payload = json.encode { type = "event", body = { kind = "clumsy.tool.invoke", id = "harmless" } } }
  assert_eq(said, nil)
  nefor.bus, nefor.engine.send = previous_bus, previous_send
end

-- Actors own decoded values through nefor.json_copy; a copied [] stays an array.
do
  local decoded = json.decode('{"arguments":[]}')
  local copied = require("nefor.json_copy").copy(decoded)
  assert_true(json.is_array(copied.arguments), "deep-copied [] retains JSON array identity")
  assert_eq(json.encode(copied), '{"arguments":[]}')
end
