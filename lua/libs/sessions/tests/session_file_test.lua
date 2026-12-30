-- The file of a session: what is written, when, and what opens again.
local Sessions = require("libs.sessions")
local protocol = require("nefor.session_protocol")
local eq, json = require("tests.lua.eq"), nefor.json

local ROOT = nefor.fs.data_root() .. "/sessions"
nefor.engine.check_log_entry = function(row)
  if type(row) ~= "table" or type(row.ts) ~= "string" or type(row.origin) ~= "string" or type(row.payload) ~= "string" then
    return nil, { code = "invalid_log_entry", message = "missing row field" }
  end
  return true
end

local bus, sent -- the sessions actor that hears the bus, and all that was on it
local function send(payload, target)
  local row = { ts = "2026-01-01T00:00:0" .. #sent % 10 .. ".000Z", origin = "step", target = target, payload = payload }
  sent[#sent + 1] = row
  if bus then bus.receive_msg(row) end
end

nefor.engine.send = send

local function start(options)
  sent = {}
  options = options or {}
  options.root = ROOT
  bus = assert(Sessions.new(options))
  return bus
end
local function says(from, body, target)
  nefor.engine.send(json.encode { type = "event", from = from, body = body }, target)
end
local function prompt(text) says("nefor-tui", { kind = "chat.input.submit", text = text or "hello" }) end
local function last() return json.decode(sent[#sent].payload).body end
local function ends()
  local ok, err
  bus.finish_after_flush(function(...) ok, err = ... end)
  return ok, err
end

local function read(path)
  local file <close> = assert(io.open(path))
  return file:read("a")
end
local function write(id, text)
  local file <close> = assert(io.open(ROOT .. "/" .. id .. ".jsonl", "w"))
  file:write(text)
end
local function current_path() return ROOT .. "/" .. bus.current_id() .. ".jsonl" end
-- The rows of the file after its first line.
local function rows()
  local out = {}
  for line in read(current_path()):gmatch("([^\n]+)\n") do out[#out + 1] = json.decode(line) end
  eq({ out[1]._session, out[1].session_id }, { true, bus.current_id() })
  table.remove(out, 1)
  return out
end
local function kinds()
  local out = {}
  for i, row in ipairs(rows()) do out[i] = (json.decode(row.payload) or { body = {} }).body.kind or row.payload end
  return out
end
local function any() end

-- === Writing ===

do -- without a prompt there is no file, also not when nefor ends
  start()
  local folder = ROOT .. "/" .. assert(bus.init())
  assert(nefor.fs.mkdir_p(folder .. "/mag"))
  says("tool-gate", { kind = "tool-gate.hello" })
  eq({ ends() }, { true })
  eq({ nefor.fs.exists(current_path()), nefor.fs.exists(folder) }, { false, false })
end

do -- the first prompt saves it with all that came before, byte for byte and in order
  start()
  nefor.engine.send(' { "body" : { "kind": "early", "text": "h\\u0065llo" }, "type" : "event" } ')
  local id = assert(bus.init("asked"))
  eq({ last().kind, last().session_id, last().request_id }, { "sessions.session_start", id, "asked" })
  says("mag", { kind = "for one" }, "nefor-tui")
  eq(nefor.fs.exists(current_path()), false)
  prompt()
  says("lead", { kind = "conversation.fact.append" })
  nefor.engine.send("no JSON")
  eq(rows(), sent)
  eq(#rows(), 6)
  eq({ ends() }, { true })
  eq(kinds()[7], "sessions.session_end")
  local count = #rows()
  says("mag", { kind = "late" })
  eq(#rows(), count)
end

do -- each session has a file of its own
  start()
  local one = assert(bus.init())
  start()
  assert(bus.init() ~= one)
  local none, err = Sessions.new { root = "" }
  eq({ none, assert(err).message }, { nil, "sessions.new: root must not be empty" })
end

-- === Opening again ===

do -- its rows come back, and what follows is added after them
  start()
  local id = assert(bus.init())
  prompt("first")
  says("mag", { kind = "for one" }, "nefor-tui")
  local saved = rows()
  ends()
  local before = read(current_path())

  start()
  says("mag", { kind = "before it opened" })
  local opened = assert(bus.open_saved(id, function(found) eq(found[2].payload, saved[2].payload) end))
  eq({ #opened.rows, opened.rows[3] }, { #saved + 1, saved[3] })
  eq({ bus.current_id(), read(ROOT .. "/" .. id .. ".jsonl") }, { nil, before }, "nothing happens until it is activated")
  opened.activate("asked")
  eq({ last().kind, last().session_id, last().request_id }, { "sessions.session_start", id, "asked" })
  prompt("second")
  local after = read(current_path())
  eq(after:sub(1, #before), before)
  local added = kinds()
  eq({ table.unpack(added, #saved + 2) }, { "before it opened", "sessions.session_start", "chat.input.submit" })
  local found = {}
  assert(bus.visit("chat.input.submit", { first = true, second = true }, function(from, body)
    found[#found + 1] = { from, body.text }
  end))
  assert(#found == 2 and found[1][1] == "nefor-tui" and found[1][2] == "first" and found[2][2] == "second")
end

do -- a file that is damaged, or no session of this name, stays as it is, and the reason is told
  local header = '{"_session":true,"session_id":"bad"}\n'
  local row = json.encode { ts = "at", origin = "step", payload = "x" } .. "\n"
  start()
  for text, problem in pairs {
    [""] = "invalid session header at line 1",
    [row] = "invalid session header at line 1",
    ['{"_session":true,"session_id":"another"}\n'] = "invalid session header at line 1",
    [header .. "{\n"] = "invalid JSON at session line 2",
    [header .. '{"payload":"x"}\n'] = "invalid session row at line 2: missing row field",
    [header .. row .. row:sub(1, -2)] = "unterminated session JSONL line 3",
  } do
    write("bad", text)
    local opened, err = bus.open_saved("bad", any)
    eq({ opened, err }, { nil, "Session import failed: " .. problem })
    eq(bus.check_import("bad", any), err)
    eq(read(ROOT .. "/bad.jsonl"), text)
  end
  write("bad", header .. row)
  eq(select(2, bus.open_saved("bad", function() return nil, "the conversation is damaged" end)),
    "Session import failed: the conversation is damaged")
  for id, problem in pairs { ["../bad"] = 'invalid session id "../bad"', gone = "session 'gone' does not exist" } do
    eq(select(2, bus.open_saved(id, any)), problem)
  end
  bus.refuse("bad", "asked", "the reason")
  eq({ last().kind, last().session_id, last().request_id, last().message }, { "sessions.transition_failed", "bad", "asked", "the reason" })
end

-- === Is it on the disk? ===

local function flush(fields, target)
  local body = protocol.flush_requested { request_id = "r" }
  for key, value in pairs(fields or {}) do body[key] = value end
  says("example-agent", body, target)
  eq({ last().kind, last().session_id, last().request_id }, { "sessions.flush_done", bus.current_id(), "r" })
  return last().error and last().error.message
end

do -- yes; or no, when the disk is full, which is said at once and holds from then on
  start()
  assert(bus.init())
  prompt()
  eq(flush(), nil)

  local open_append = nefor.fs.open_append
  nefor.fs.open_append = function(path)
    local file = assert(open_append(path))
    local full = false
    return { flush = function() return file:flush() end, close = function() return file:close() end,
      write = function(_, line)
        full = full or line:find("too much", 1, true)
        if full then return nil, "disk full" end
        return file:write(line)
      end }
  end
  start()
  assert(bus.init())
  prompt()
  says("tool-gate", { kind = "tool.result", output = "too much" })
  eq({ last().kind, last().message }, { "sessions.persistence_failed", "disk full" })
  says("tool-gate", { kind = "tool.result", output = "more" })
  eq(last().output, "more", "said once")
  eq(flush(), "disk full")
  eq({ ends() }, { nil, "disk full" })
  nefor.fs.open_append = open_append
end

do -- with no prompt there is nothing to save. Only a config that hands its session over may ask then
  local NOTHING = "No session transcript was opened for the request"
  for _, case in ipairs {
    { config = true, request = true, problem = nil }, { config = nil, request = true, problem = NOTHING },
    { config = true, request = nil, problem = NOTHING },
  } do
    start { allow_empty_handoff = case.config }
    assert(bus.init())
    eq(flush({ allow_empty_handoff = case.request }, "sessions"), case.problem)
    eq(nefor.fs.exists(current_path()), false)
  end
end
