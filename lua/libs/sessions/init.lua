-- Saves the session: what is on the bus goes to `<root>/<session id>.jsonl`, a row for each
-- entry. An engine runs one session, a new one or a saved one that goes on.
--
-- The file appears with the first prompt, and gets everything from before it too. So nothing
-- is left of a session in which nothing was asked.
--
-- What it says on the bus is in lua/nefor/session_protocol.lua: that a session was opened or
-- couldn't be, that the file can't be written, that all of it is written (when somebody
-- asked), and in the file, that the session ended.

local chat_protocol = require("nefor.chat_protocol")
local session_protocol = require("nefor.session_protocol")
local envelope = require("core.envelope")
local event = require("core.event")
local settings = require("core.settings")
local json = nefor.json

local NAME = "sessions"

local function uuid_v4()
  local id = ("xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx"):gsub("[xy]", function(place)
    local digit = place == "x" and math.random(0, 15) or math.random(8, 11)
    return ("%x"):format(digit)
  end)
  return id
end

-- An ID names a file and a folder in the folder of the sessions.
local function is_session_id(id)
  return type(id) == "string" and id ~= "" and id ~= "." and id ~= ".." and not id:find("[/\\]")
end

local function encode_row(entry)
  return json.encode { ts = entry.ts, origin = entry.origin, target = entry.target, payload = entry.payload } .. "\n"
end

-- The rows of a session's file, and its lines as they are, or nil and what is wrong with it.
local function read_rows(file, session_id)
  local rows, lines = {}, {}
  while true do
    local number = #lines + 1
    local line, problem = file:read("L")
    if problem then return nil, "cannot read session JSONL line " .. number .. ": " .. problem end
    if not line and number > 1 then return { rows = rows, lines = lines } end
    if not line then return nil, "invalid session header at line 1" end
    if line:sub(-1) ~= "\n" then return nil, "unterminated session JSONL line " .. number end
    lines[number] = line
    local row = json.decode(line)
    if row == nil then return nil, "invalid JSON at session line " .. number end
    if number == 1 then
      if type(row) ~= "table" or row._session ~= true or row.session_id ~= session_id then
        return nil, "invalid session header at line 1"
      end
    else
      local _, invalid = nefor.engine.check_log_entry(row)
      if invalid then return nil, ("invalid session row at line %d: %s"):format(number, invalid.message) end
      local target = type(row.target) == "string" and row.target or nil
      rows[number - 1] = { ts = row.ts, origin = row.origin, target = target, payload = row.payload }
    end
  end
end

-- `options`:
--
--   root                  the folder of the sessions
--   allow_empty_handoff   when somebody asks whether all is written and nothing was asked yet,
--                         that is an error. With this it isn't, for a request that has
--                         `allow_empty_handoff` too: the terminal goes on to another session.
local function new(options)
  local wrong = settings.problem(options, { root = "string", allow_empty_handoff = "boolean?" })
  if wrong then return nil, { code = "invalid_sessions_config", message = "sessions.new: " .. wrong } end
  local root = options.root

  -- Tells this run of nefor from others with the same session.
  local producer_id = uuid_v4()
  local session_id, path -- once it is open
  local file             -- since the first prompt
  local unsaved = {}     -- what was on the bus before that
  local failure          -- { code, message }: the file couldn't be written. Nothing more is.
  local final_flush      -- { id, done }: our own request, after which nothing is saved
  local over = false

  local function say(body)
    body.producer_id = producer_id
    envelope.emit_as(NAME, nil, body)
  end

  local function fail(problem)
    if failure then return end
    failure = { code = "persistence_failed", message = tostring(problem) }
    say(session_protocol.persistence_failed { session_id = session_id, message = failure.message })
  end

  -- === Writing ===

  local function write(rows)
    for _, entry in ipairs(rows) do
      local written, problem = file:write(encode_row(entry))
      if not written then return fail(problem) end
    end
    local flushed, problem = file:flush()
    if not flushed then fail(problem) end
  end

  local function create_file()
    local made, problem = nefor.fs.mkdir_p(root)
    if not made then return fail(problem) end
    file, problem = nefor.fs.open_append(path)
    if not file then return fail(problem) end
    local header = json.encode { _session = true, session_id = session_id, started_at = nefor.engine.now() }
    local written
    written, problem = file:write(header .. "\n")
    if not written then fail(problem) end
  end

  local function save(entry, is_prompt)
    if failure then return end
    if file then return write { entry } end
    unsaved[#unsaved + 1] = entry
    if not session_id or not is_prompt then return end
    create_file()
    if not failure then write(unsaved) end
    unsaved = {}
  end

  -- Returns true, or nil and why the session isn't saved: `problem`, if there was one before.
  local function close_file(problem)
    if file and not file:close() then
      problem = (problem and problem .. "; " or "") .. "Failed to close session file"
    end
    if problem then return nil, problem end
    return true
  end

  local function end_session()
    over = true
    if failure then return close_file(failure.message) end
    if not file then
      -- Tools may have written into the session's folder.
      local removed, problem = nefor.fs.remove_dir_all(root .. "/" .. session_id)
      if not removed and nefor.fs.exists(root .. "/" .. session_id) then return nil, problem end
      return true
    end
    local ending = session_protocol.session_end { session_id = session_id, producer_id = producer_id }
    local now = nefor.engine.now()
    local row = { ts = now, origin = "step", payload = json.encode { type = "event", from = NAME, ts = now, body = ending } }
    local ok, problem = file:check_path(path)
    if ok then ok, problem = file:write(encode_row(row)) end
    if ok then ok, problem = file:sync(path) end
    return close_file(not ok and tostring(problem) or nil)
  end

  -- === Opening ===

  local function announce(request_id)
    say(session_protocol.session_start { session_id = session_id, request_id = request_id })
  end

  -- Opens a new session and returns its ID. `request_id` comes back with the announcement.
  local function init(request_id)
    session_id = uuid_v4()
    path = root .. "/" .. session_id .. ".jsonl"
    announce(request_id)
    return session_id
  end

  local function load(id, validate)
    if not is_session_id(id) then return nil, ("invalid session id %q"):format(tostring(id)) end
    local saved, problem, errno = io.open(root .. "/" .. id .. ".jsonl", "r")
    if not saved and errno == 2 then return nil, ("session '%s' does not exist"):format(id) end
    if not saved then return nil, "Failed to acquire session reader: " .. problem end
    local loaded, read_error = read_rows(saved, id)
    saved:close()
    if not loaded then return nil, "Session import failed: " .. read_error end
    local _, invalid = validate(loaded.rows)
    if invalid then
      return nil, "Session import failed: " .. (type(invalid) == "table" and invalid.message or invalid)
    end
    return loaded
  end

  -- Why this session can't be opened, or nil. `validate(rows)` returns nil and a problem
  -- when the config can't go on from these rows.
  local function check_import(id, validate)
    local _, problem = load(id, validate)
    if problem then return problem end
  end

  -- Reads a saved session, and nothing changes yet. Returns its `rows`, for whoever goes on
  -- from them, `activate(request_id)`, which opens it, and `discard()`, which doesn't.
  local function open_saved(id, validate)
    local loaded, load_error = load(id, validate)
    if not loaded then return nil, load_error end
    local rows, lines = loaded.rows, loaded.lines
    local saved_path = root .. "/" .. id .. ".jsonl"
    -- Somebody may have written to it since.
    local saved, problem = nefor.fs.open_verified_append(saved_path, lines)
    if not saved then return nil, tostring(problem) end
    local function activate(request_id)
      session_id, path, file = id, saved_path, saved
      write(unsaved)
      unsaved = {}
      announce(request_id)
      return id
    end
    return { rows = rows, activate = activate, discard = function() saved:close() end }
  end

  -- Says that a saved session can't be opened, for a config that opens none then.
  local function refuse(id, request_id, reason)
    say(session_protocol.transition_failed {
      operation = "resume", request_id = request_id, session_id = id, message = reason,
    })
  end

  -- Read one kind of event on demand, without holding the transcript or
  -- replaying messages to live actors. Only the open session can be read.
  local function visit(kind, ids, receive)
    if failure then return nil, failure.message end
    if not file then return nil, "this session has no saved transcript" end
    local journal <close>, problem = io.open(path, "r")
    if not journal then return nil, problem end
    -- Kind and opaque ids are plain ASCII. Text mentioning an id also
    -- matches, so the reader still checks the decoded event's identity.
    local function candidate(line)
      if not line:find(kind, 1, true) then return false end
      for id in pairs(ids) do if line:find(id, 1, true) then return true end end
      return false
    end
    for line in journal:lines() do
      if candidate(line) then
        local row = json.decode(line)
        if not row then return nil, "invalid session row" end
        local message = row.payload and event.decode(row)
        if message and message.kind == kind then receive(message.decoded.from, message.body) end
      end
    end
    return true
  end

  -- === The bus ===

  local function answer_flush(request)
    local may_be_empty = options.allow_empty_handoff and request.allow_empty_handoff
    if file and not failure then
      local flushed, problem = file:flush()
      if not flushed then fail(problem) end
    elseif not file and not may_be_empty then
      fail("No session transcript was opened for the request")
    end
    say(session_protocol.flush_done { request_id = request.request_id, session_id = session_id, error = failure })
  end

  local function receive_msg(entry)
    if over then return end
    local message = event.decode(entry)
    local kind = message and message.kind
    local flush = kind == session_protocol.flush_requested.kind and message.body or nil
    if flush and final_flush and flush.request_id == final_flush.id then
      return final_flush.done(end_session())
    end
    save(entry, kind == chat_protocol.submitted.kind)
    if flush then answer_flush(flush) end
  end

  -- Saves what is on the bus by now, ends the session and calls `done(true)`, or
  -- `done(nil, problem)`.
  local function finish_after_flush(done)
    if not session_id then
      over = true
      return done(true)
    end
    -- The bus keeps the order: when this comes back, all that was said before has come.
    final_flush = { id = uuid_v4(), done = done }
    envelope.emit_as(NAME, NAME, session_protocol.flush_requested { request_id = final_flush.id })
  end

  return {
    name = NAME,
    receive_msg = receive_msg,
    init = init,
    check_import = check_import,
    open_saved = open_saved,
    visit = visit,
    refuse = refuse,
    finish_after_flush = finish_after_flush,
    producer_id = function() return producer_id end,
    current_id = function() return session_id end,
  }
end

return { new = new }
