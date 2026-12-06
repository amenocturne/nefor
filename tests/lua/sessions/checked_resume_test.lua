local factory = require("libs.sessions")
local root = os.getenv("NEFOR_DATA_DIR")
local fs, engine, json = nefor.fs, nefor.engine, nefor.json

for _, case in ipairs({ "header", "legacy", "late" }) do
  local id = "selected-" .. case
  local path = root .. "/" .. id .. ".jsonl"
  local payloads, rows, expected = {}, {}, {}
  if case ~= "legacy" then
    rows[1] = json.encode { _session = true, session_id = id } .. "\n"
  end
  for i = 1, 150 do
    local payload = json.encode { from = "fixture", body = { kind = "fixture.saved", seq = i } }
    payloads[payload] = 0
    rows[#rows + 1] = json.encode { origin = "step", ts = i, payload = payload } .. "\n"
    expected[i] = payload
  end
  if case == "late" then rows[#rows + 1] = "{invalid\n" end
  local bytes = table.concat(rows)
  assert(fs.write_file(path, bytes).ok)

  local open_scan, decode = fs.open_append_scan, json.decode
  local reads, decodes, callbacks, writers, activations = 0, 0, 0, 0, 0
  local sent, tasks, passed = {}, {}, {}
  local verify_started = false
  fs.open_append_scan = function(file)
    assert(file == path)
    local scan, total = assert(open_scan(file))
    return {
      read_line = function()
        reads = reads + 1
        return scan:read_line()
      end,
      verify_append = function()
        assert(reads == #rows and #sent == 0)
        verify_started = true
        local done, writer, err = scan:verify_append()
        if writer then writers = writers + 1 end
        return done, writer, err
      end,
      close = function() scan:close() end,
    }, total
  end
  json.decode = function(wire)
    if payloads[wire] ~= nil then payloads[wire] = payloads[wire] + 1 end
    if wire:sub(-1) == "\n" then decodes = decodes + 1 end
    return decode(wire)
  end
  engine.defer = function(task) tasks[#tasks + 1] = task end
  engine.send = function(wire)
    local body = decode(wire).body
    sent[#sent + 1] = body
    if body.kind == "fixture.saved" then passed[#passed + 1] = wire end
  end

  local sessions = assert(factory.new { root = root })
  sessions.init_checked(id, "cli-request", "cli-opening", function(active)
    assert(active == id and sessions.current_id() == id and writers == 1)
    assert(not sessions.ready())
    activations = activations + 1
  end)
  while #tasks > 0 do
    callbacks = callbacks + 1
    assert(callbacks < 16)
    local before = reads
    table.remove(tasks, 1)()
    assert(reads - before <= 64)
    if reads < #rows then assert(#sent == 0 and not sessions.ready() and sessions.current_id() == nil) end
  end
  assert(reads == #rows and decodes == #rows and callbacks >= 3)
  for _, count in pairs(payloads) do assert(count == 1, "saved payload was not decoded exactly once") end
  if case == "late" then
    assert(not verify_started and writers == 0 and activations == 0 and #passed == 0)
    assert(not sessions.ready() and sessions.current_id() == nil and #sent == 1)
    assert(sent[1].kind == "sessions.transition_failed" and sent[1].before_activation)
    assert(sent[1].message:find("invalid JSON", 1, true))
  else
    assert(verify_started and writers == 1 and activations == 1 and sessions.ready())
    assert(#passed == #expected)
    for i, payload in ipairs(expected) do assert(passed[i] == payload, "changed or reordered history") end
    assert(sent[1].kind == "sessions.session_start" and sent[#sent].kind == "sessions.resume_done")
    assert(sent[#sent].replayed == #expected)
  end
  for _, body in ipairs({ sent[1], sent[#sent] }) do
    assert(body.session_id == id and body.request_id == "cli-request" and body.resume_id == "cli-opening")
    assert(body.producer_id == sessions.producer_id())
  end
  assert(fs.read(path) == bytes)
  sessions.handle_shutdown()
  fs.open_append_scan, json.decode = open_scan, decode
end
