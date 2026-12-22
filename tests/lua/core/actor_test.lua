local json = nefor.json
local actor = require("core.actor")
local event = require("core.event")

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
  local evt, err = event.decode({
    payload = json.encode({ type = "event", body = { kind = "tool.result", id = "x" } }),
  })
  assert_true(evt ~= nil, "valid event decodes: " .. tostring(err))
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
  local previous_bus = nefor.bus
  local fold
  nefor.bus = { on_fold = function(handler, with_index)
    assert_true(with_index, "indexed fold requests the native index")
    fold = handler
  end }
  local received, before, index
  actor.spawn { name = "history", read_fold_index = true, receive_msg = function(entry, prior, position)
    received, before, index = entry, prior, position
  end }
  actor.install()
  local row = { payload = "saved" }
  fold(row, true, 7)
  assert_eq(received, row)
  assert_eq(before, true)
  assert_eq(index, 7)
  actor._reset()
  nefor.bus = previous_bus
end

-- A spawned process's stdout lines reach its actor's line handler as written.
do
  local spawned, batches = {}, {}
  local previous_plugins = nefor.plugins
  nefor.plugins = { spawn = function(spec) spawned[#spawned + 1] = spec end }
  actor.spawn { name = "lines", command = { "/bin/cat" }, receive_msg = function() end,
    from_plugin_lines = function(lines) batches[#batches + 1] = lines end }
  assert_eq(#spawned, 1)
  assert_eq(spawned[1].name, "lines")
  assert_eq(spawned[1].command[1], "/bin/cat")

  actor.invoke_from_plugin_batch("lines", { " not json ", "{}" })
  assert_eq(#batches, 1, "one batch, one call")
  assert_eq(batches[1][1], " not json ", "lines arrive as written")
  assert_eq(batches[1][2], "{}")
  actor.invoke_from_plugin_batch("unknown", { "x" })
  assert_eq(#batches, 1, "lines of a process no actor spawned go nowhere")

  local ok, err = pcall(actor.spawn, { name = "deaf", command = { "/bin/cat" }, receive_msg = function() end })
  assert_true(not ok and tostring(err):find("from_plugin_lines", 1, true), "a process nobody reads is refused")
  assert_eq(#spawned, 1, "the refused process is not started")

  actor._reset()
  nefor.plugins = previous_plugins
end

-- A rejected duplicate spawn leaves the original actor and its line handler in place.
do
  local names, original, replacement = {}, {}, {}
  local previous_plugins, previous_bus = nefor.plugins, nefor.bus
  local subscriptions = 0
  nefor.plugins = { spawn = function(spec)
    assert(not names[spec.name], "duplicate native peer")
    names[spec.name] = true
  end }
  nefor.bus = { on_event = function() subscriptions = subscriptions + 1 end }
  actor.install()
  local function spawn(sink)
    actor.spawn { name = "p", command = { "unused" }, receive_msg = function() end,
      from_plugin_lines = function(lines) sink[#sink + 1] = lines[1] end }
  end
  spawn(original)
  local ok, err = pcall(spawn, replacement)
  assert_eq(ok, false)
  assert_true(tostring(err):find("duplicate native peer", 1, true) ~= nil)
  assert_eq(#actor.actors, 1, "the duplicate is not registered")
  assert_eq(subscriptions, 1, "the duplicate is not subscribed")
  actor.invoke_from_plugin_batch("p", { "line" })
  assert_eq(original[1], "line", "the original handler still reads the process")
  assert_eq(#replacement, 0)
  actor._reset()
  nefor.plugins, nefor.bus = previous_plugins, previous_bus
end

-- Actors own decoded values through nefor.json_copy; a copied [] stays an array.
do
  local decoded = json.decode('{"arguments":[]}')
  local copied = require("nefor.json_copy").copy(decoded)
  assert_true(json.is_array(copied.arguments), "deep-copied [] retains JSON array identity")
  assert_eq(json.encode(copied), '{"arguments":[]}')
end
