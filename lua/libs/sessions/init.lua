-- lua/libs/sessions/init.lua — session-management actor.
--
-- Owns session knowledge: id, on-disk jsonl path, persistence of bus
-- traffic, and cold startup resume. A resume reads the journal once and
-- publishes it to the bus (`init_import`); actors fold those rows
-- themselves, and nothing is sent again or written again.
--
-- The explicit test-only escape-hatch module (`require("sessions.test")`)
-- lives under `tests/lua/sessions/test.lua` and is on package.path only
-- in the Rust test harness.
--
-- ## Public bus protocol
--
-- Control events. Live controls are recorded, not re-executed.
--
--   sessions.session_start { session_id, producer_id, from_resume?, request_id?, resume_id? }
--   sessions.session_end   { session_id }
--   sessions.transition_failed { operation, request_id?, session_id?, message, resume_id? }
--   sessions.resume_done    { session_id, request_id?, replayed, resume_id }
--     ↑ emitted
--
--     ↓ consumes the targeted writer flush request
--
--
-- ## On-disk path
--
-- The composition supplies the selected root to `new` before
-- activating the returned actor. Path: `<sessions-root>/<id>.jsonl`.

local chat_protocol = require("nefor.chat_protocol")
local session_protocol = require("nefor.session_protocol")
local json = nefor.json
local event = require("core.event")
local replay = require("libs.sessions.replay")

-- Lua 5.4 seeds math.random randomly for each state; reseeding from the
-- clock would only make ids minted in the same second collide.

-- Pure-Lua UUID v4. RFC 4122 version + variant nibbles in the right slots.
---@return string
local function uuid_v4()
  local function hex(n) return string.format("%x", math.random(0, n)) end
  local function hex_n(n)
    local out = {}
    for _ = 1, n do out[#out + 1] = hex(15) end
    return table.concat(out)
  end
  return string.format(
    "%s-%s-4%s-%s%s-%s",
    hex_n(8), hex_n(4), hex_n(3),
    ({ "8", "9", "a", "b" })[math.random(1, 4)],
    hex_n(3), hex_n(12)
  )
end

-- Stable across opens in this Lua VM, where the action and run producers live.
local producer_id = uuid_v4()

local function new(options, test_hooks)
  local sessions_dir = type(options) == "table" and options.root
  if type(sessions_dir) ~= "string" or sessions_dir == "" then
    return nil, { code = "invalid_sessions_config", message = "sessions.new: root must be a non-empty string" }
  end

  local allow_empty_handoff = options.allow_empty_handoff == true

  local state = {
    ---@type string|nil
    current_session_id   = nil,
    ---@type string|nil
    current_session_path = nil,
    ---@type file*|nil
    current_session_file = nil,

    -- Buffer the raw prefix until a first submit commits this session.
    -- Discard the prefix if the startup-only session never gets a submit.
    pending = {},
    should_prune_session = true,

    -- The live bus starts before the first opening: under the owned executor
    -- the session opens after boot, while peers already advertise. The
    -- generation's first opening keeps that prefix, in log order.
    boot_pending = {},

    initialised = false,
    shutting_down = false,
  }

  local persistence_failed
  local transition_failed
  local persistence_error

  ---@param id string
  ---@return string
  local function session_path_for(id)
    return sessions_dir .. "/" .. id .. ".jsonl"
  end

  local function close_file(fh, failure)
    local closed, err = fh:close()
    if not closed then
      local message = "Failed to close session file: " .. tostring(err or "already closed")
      return nil, failure and (failure .. "; " .. message) or message
    end
    if failure then return nil, failure end
    return true
  end

  local function open_session_file(path, session_id)
    local dir = nefor.fs.mkdir_p(sessions_dir)
    if not dir.ok then return nil, dir.error end
    local probe, probe_error, errno = io.open(path, "r")
    if not probe and errno ~= 2 then return nil, probe_error end -- ENOENT on first submit
    local has_content = false
    if probe then
      local line, read_error = probe:read("*l")
      local closed, err = close_file(probe, read_error)
      if not closed then return nil, err end
      has_content = (line or "") ~= ""
    end
    local fh, err = nefor.fs.open_append(path)
    if not fh then return nil, err end
    if not has_content then
      local encoded, header_line = pcall(json.encode, {
        _session   = true,
        session_id = session_id,
        started_at = nefor.engine.now(),
      })
      if not encoded then return close_file(fh, tostring(header_line)) end
      local ok, failure = fh:write(header_line .. "\n")
      if ok then ok, failure = fh:flush() end
      if not ok then return close_file(fh, failure) end
    end
    return fh
  end

  local function close_session_file(failure)
    local fh = state.current_session_file
    state.current_session_file = nil
    if fh then return close_file(fh, failure) end
    if failure then return nil, failure end
    return true
  end

  -- The live prefix for the generation's first opening, once.
  local function take_boot_prefix()
    local prefix = state.boot_pending or {}
    state.boot_pending = nil
    return prefix
  end

  local function close_and_prune_if_empty()
    local closed, err = close_session_file()
    if not closed then return nil, err end
    state.pending = {}
    if not state.current_session_path then return true end
    -- An opening without a submit normally has no journal or output directory.
    local removed, remove_error, errno = os.remove(state.current_session_path)
    if not removed and errno ~= 2 then return nil, remove_error end
    local dir = sessions_dir .. "/" .. state.current_session_id
    if nefor.fs.exists(dir) then
      local result = nefor.fs.remove_dir_all(dir)
      if not result.ok then return nil, result.error end
    end
    return true
  end

  local function ensure_current_session_file()
    if state.current_session_file then return state.current_session_file end
    if not state.current_session_path then return nil end
    local fh, err =
        open_session_file(state.current_session_path, state.current_session_id)
    if not fh then
      if nefor.log then
        nefor.log.error("sessions: failed to open session file", {
          path = state.current_session_path, error = err,
        })
      end
      persistence_failed(err)
      return nil
    end
    state.current_session_file = fh
    -- The first submit committed this session, even if a later append fails.
    state.should_prune_session = false
    return fh
  end

  local function control_envelope(body)
    body.producer_id = producer_id
    return { type = "event", from = "sessions", ts = nefor.engine.now(), body = body }
  end

  local function send_control(body)
    nefor.engine.send(json.encode(control_envelope(body)))
  end

  persistence_failed = function(message)
    if persistence_error then return end
    persistence_error = { code = "persistence_failed", message = tostring(message) }
    send_control(session_protocol.persistence_failed {
      session_id = state.current_session_id, message = tostring(message),
    })
  end

  local function append_row(fh, entry)
    local ok, line = pcall(json.encode, {
      ts      = entry.ts,
      origin  = entry.origin,
      target  = entry.target,
      payload = entry.payload,
    })
    if not ok then return nil, tostring(line) end
    return fh:write(line .. "\n")
  end

  local function write_rows(fh, rows)
    for _, row in ipairs(rows) do
      local written, err = append_row(fh, row)
      if not written then return nil, err end
    end
    return fh:flush()
  end

  local function persist_envelope(entry, kind)
    if not state.current_session_path and state.boot_pending then
      state.boot_pending[#state.boot_pending + 1] = entry
      return
    end
    if not state.current_session_path or persistence_error then return end
    local fh = state.current_session_file
    local pending = state.pending
    if not fh then
      pending[#pending + 1] = entry
      if kind ~= chat_protocol.submitted.kind then return end
      fh = ensure_current_session_file()
      if not fh then return end
      state.pending = {}
    else
      pending = { entry }
    end

    local flushed, flush_error = write_rows(fh, pending)
    if not flushed then
      persistence_failed(flush_error)
      return
    end
    state.should_prune_session = false
  end

  local function file_size(fh)
    local start, err = fh:seek()
    if start == nil then return nil, err end
    local total
    total, err = fh:seek("end")
    if total == nil then return nil, err end
    local reset
    reset, err = fh:seek("set", start)
    if reset == nil then return nil, err end
    return total
  end

  local function valid_session_id(id)
    return type(id) == "string" and id ~= "" and id ~= "." and id ~= ".."
      and not id:find("/", 1, true) and not id:find("\\", 1, true)
  end

  local function acquire_session(action, session_id)
    if not valid_session_id(session_id) then
      return nil, string.format("invalid session id %q", tostring(session_id))
    end
    local path = session_path_for(session_id)
    if action == "create" then
      if nefor.fs.exists(path) or nefor.fs.exists(sessions_dir .. "/" .. session_id) then
        return nil, string.format("session '%s' already exists", session_id)
      end
      -- Startup may be transient; only the first submit requires a writable journal.
      nefor.fs.mkdir_p(sessions_dir)
    end
    return { ok = true, path = path }
  end

  transition_failed = function(operation, request_id, session_id, message, resume_id, before_activation)
    send_control(session_protocol.transition_failed {
      operation = operation,
      request_id = request_id,
      session_id = session_id,
      message = message or "Failed to acquire the requested session.",
      resume_id = resume_id,
      before_activation = before_activation,
    })
  end

  local function valid_opening_ids(operation, session_id, request_id, resume_id)
    local valid_request = replay.optional_id(request_id)
    if valid_request and replay.optional_id(resume_id) then return true end
    local field = valid_request and "resume_id" or "request_id"
    transition_failed(operation, valid_request and request_id or nil, session_id,
      field .. " must be absent or a non-empty string", nil, true)
    return false
  end

  local function read_import(reader, target_session_id, verify_append)
    local total, err = file_size(reader)
    if not total then return nil, "Failed to acquire session reader: " .. err end
    local journal = verify_append and {}
    local rows, offset, index = {}, 0, 0
    local json_null = json.decode("null")
    repeat
      index = index + 1
      local line, read_error = reader:read("*L")
      if not line then
        return nil, "cannot read session JSONL line " .. index .. (read_error and ": " .. read_error or "")
      end
      if line:sub(-1) ~= "\n" then return nil, "unterminated session JSONL line " .. index end
      if journal then journal[index] = line end
      offset = offset + #line
      local decoded, row = pcall(json.decode, line)
      if not decoded then return nil, "invalid JSON at session line " .. index end
      if index == 1 then
        if type(row) ~= "table" or row._session ~= true or row.session_id ~= target_session_id then
          return nil, "invalid session header at line 1"
        end
      else
        local valid, failure = nefor.engine.check_log_entry(row)
        if not valid then return nil, ("invalid session row at line %d: %s"):format(index, failure.message) end
        local target = row.target
        if target == json_null then target = nil end
        rows[index - 1] = { ts = row.ts, origin = row.origin, target = target, payload = row.payload }
      end
    until offset >= total
    if offset ~= total then return nil, "session file changed during import" end
    return { rows = rows, journal = journal, json_null = json_null }
  end

  local function import_failure(err)
    return "Session import failed: " .. (type(err) == "table" and err.message or err)
  end

  local function load_import(target_session_id, validate_import, verify_append)
    local acquired, err = acquire_session("resume", target_session_id)
    if not acquired then return nil, err end
    local reader, read_error, errno = io.open(acquired.path, "r")
    if not reader then
      if errno == 2 then return nil, string.format("session '%s' does not exist", target_session_id) end
      return nil, "Failed to acquire session reader: " .. read_error
    end
    local snapshot, failure = read_import(reader, target_session_id, verify_append)
    local closed, close_error = close_file(reader, failure)
    if not closed then return nil, import_failure(close_error) end
    local _, validation_error = validate_import(snapshot.rows)
    if validation_error then return nil, import_failure(validation_error) end
    snapshot.path = acquired.path
    return snapshot
  end

  -- Check a selection without changing the open writer or publishing anything.
  local function check_import(target_session_id, validate_import)
    local _, err = load_import(target_session_id, validate_import)
    return err
  end

  ---@param target_session_id string
  ---@param request_id string|nil
  ---@param resume_id string|nil Opening identity supplied by the startup composition, if already allocated.
  local function open_saved(target_session_id, request_id, resume_id, validate_import, prepare_import, defer_activation)
    if not valid_opening_ids("resume", target_session_id, request_id, resume_id) then return nil end
    local function reject(message)
      local function publish()
        transition_failed("resume", request_id, target_session_id, message, resume_id, true)
      end
      -- Recovery through the private frontend also needs the startup barrier.
      if defer_activation then defer_activation(publish) else publish() end
    end

    local snapshot, import_error = load_import(target_session_id, validate_import, true)
    if not snapshot then return reject(import_error) end
    resume_id = resume_id or uuid_v4()
    local opening = control_envelope(session_protocol.session_start {
      session_id = target_session_id, from_resume = true, request_id = request_id, resume_id = resume_id,
      from_import = true,
    })
    local done = control_envelope(session_protocol.resume_ended {
      session_id = target_session_id, request_id = request_id, replayed = #snapshot.rows, resume_id = resume_id,
    })
    local encoded, import_start = pcall(json.encode, opening)
    if not encoded then return reject(import_failure(tostring(import_start))) end
    local done_encoded, import_done = pcall(json.encode, done)
    if not done_encoded then return reject(import_failure(tostring(import_done))) end
    if prepare_import then
      local _, failure = prepare_import(snapshot.rows, opening, done, snapshot.json_null)
      if failure then return reject(import_failure(failure)) end
    end
    local path = snapshot.path
    local fh, err = nefor.fs.open_verified_append(path, snapshot.journal)
    snapshot.journal = nil
    if not fh then
      if nefor.log then nefor.log.error("sessions.resume: failed to open session file", {
        path = path, error = err,
      }) end
      reject(tostring(err))
      return nil
    end
    local saved_count, before_saved = #snapshot.rows, 0
    if saved_count > 0 then
      local position, failure = nefor.engine.publish(snapshot.rows)
      if not position then
        local _, message = close_file(fh, import_failure(failure))
        return reject(message)
      end
      before_saved = position - saved_count
    end
    local function activate()
      state.current_session_id = target_session_id
      state.current_session_path = path
      state.current_session_file = fh
      state.should_prune_session = false
      -- Live rows that preceded activation belong to this opening, in log
      -- order, before its opening facts.
      local prefix = take_boot_prefix()
      if #prefix > 0 and not persistence_error then
        local written, write_error = write_rows(fh, prefix)
        if not written then persistence_failed(write_error) end
      end
      nefor.engine.send(import_start)
      nefor.engine.send(import_done)
    end
    if defer_activation then
      -- Keep the writer and opening facts inactive until the composition
      -- has installed its readers and settled its startup prerequisites.
      defer_activation(activate, function()
        local closed, failure = close_file(fh)
        if not closed then transition_failed("resume", request_id, target_session_id, failure, resume_id, true) end
        return closed, failure
      end)
    else
      activate()
    end
    return target_session_id, saved_count, before_saved
  end

  local function do_shutdown()
    state.shutting_down = true
    if persistence_error then return close_session_file(persistence_error.message) end
    if state.should_prune_session then return close_and_prune_if_empty() end
    local fh, path = state.current_session_file, state.current_session_path
    if not fh then return nil, "Missing session journal" end
    local ending = control_envelope(session_protocol.session_end { session_id = state.current_session_id })
    local ok, err = fh:check_path(path)
    if ok then
      ok, err = append_row(fh, { ts = ending.ts, origin = "step", payload = json.encode(ending) })
    end
    if not ok then return close_session_file(err) end
    local synced, sync_error = fh:sync(path)
    if not synced then return close_session_file(sync_error) end
    return close_session_file()
  end

  ---@param target_session_id string|nil
  ---@param request_id string|nil
  ---@param resume_id string|nil
  local function do_init(target_session_id, request_id, resume_id, validate_import, prepare_import, defer_activation)
    if state.initialised then
      if nefor.log then
        nefor.log.warn("sessions.init: already initialised; ignoring", {
          session_id = state.current_session_id,
        })
      end
      return state.current_session_id
    end

    local resuming = target_session_id and target_session_id ~= ""
    assert(not resuming or type(validate_import) == "function",
      "a resume reads the journal as an import: use init_import")
    if not resuming and not valid_opening_ids("new", nil, request_id, resume_id) then return nil end
    state.initialised = true

    if resuming then
      local resumed, saved_count, before_saved = open_saved(target_session_id, request_id, resume_id, validate_import, prepare_import, defer_activation)
      if not resumed then state.initialised = false end
      return resumed, saved_count, before_saved
    end

    local id = uuid_v4()
    local acquired, error_message = acquire_session("create", id)
    if not acquired then
      state.initialised = false
      if prepare_import and request_id ~= nil then
        transition_failed("new", request_id, nil, error_message, nil, true)
      end
      return nil
    end
    state.current_session_id = id
    state.current_session_path = acquired.path
    state.current_session_file = nil
    state.should_prune_session = true
    -- Written with the first submit, like every row before it.
    state.pending = take_boot_prefix()
    send_control(session_protocol.session_start { session_id = id, request_id = request_id })
    if nefor.log then nefor.log.info("sessions.init: session opened", { session_id = id, path = acquired.path }) end
    return id
  end

  local final_flush
  local function finish_after_flush(done)
    -- No session was opened (for example a resume that failed): there is
    -- nothing to save, so there is nothing to wait for on the bus.
    if state.current_session_id == nil then
      state.shutting_down = true
      return done(true)
    end
    local id = uuid_v4()
    final_flush = { id = id, done = done }
    local sent, err = require("core.envelope").checked_emit_as("sessions", "sessions",
      session_protocol.flush_requested { request_id = id })
    if not sent then
      final_flush = nil
      done(nil, err)
    end
  end

  -- receive_msg — runtime-driven inbound handler.
  ---@param entry { ts: string?, origin: string?, target: string?, payload: string }
  local function receive_msg(entry, before_attachment)
    -- Saved rows are already in the journal; there is nothing to decode.
    if entry.historical or state.shutting_down then return end
    local saved = event.decode(entry)
    local kind = saved and saved.kind
    local decoded = saved and saved.decoded

    if final_flush and kind == session_protocol.flush_requested.kind
      and decoded.body.request_id == final_flush.id and not before_attachment and entry.origin == "step"
        and entry.target == "sessions" and decoded.from == "sessions" then
      local done = final_flush.done
      final_flush = nil
      local ok, err = do_shutdown()
      done(ok, err)
      return
    end
    persist_envelope(entry, kind)
    if kind == session_protocol.flush_requested.kind then
      if before_attachment then return end
      -- A plugin's actor publishes broadcasts. Only the composition can target
      -- the recorder on the ordered bus.
      local body = decoded.body
      local empty_handoff = allow_empty_handoff and body.allow_empty_handoff == true
        and entry.origin == "step" and entry.target == "sessions" and not entry.historical
        and decoded.type == "event" and decoded.from == "example-agent"
        and body.request_id ~= nil and replay.optional_id(body.request_id)
        and body.session_id == state.current_session_id and body.producer_id == producer_id
        and not state.shutting_down and state.current_session_id ~= nil
        and state.current_session_path ~= nil and state.should_prune_session
      if state.current_session_file then
        local ok, err = state.current_session_file:flush()
        if not ok then persistence_failed(err) end
      elseif not persistence_error and not empty_handoff then
        persistence_failed("No session transcript was opened for the request")
      end
      send_control(session_protocol.flush_done {
        request_id = decoded.body.request_id, session_id = state.current_session_id,
        error = persistence_error,
      })
      return
    end

  end

  local actor = {
    -- actor contract
    name        = "sessions",
    receive_msg = receive_msg,
    read_all_entries = true,

    -- public Lua API
    init             = do_init,
    check_import     = check_import,
    -- Returns the session ID, saved row count, and position before the saved rows.
    init_import      = function(id, request_id, resume_id, validate_import, prepare_import, defer_activation)
      assert(type(validate_import) == "function", "init_import requires a session import validator")
      return do_init(id, request_id, resume_id, validate_import, prepare_import, defer_activation)
    end,
    ready            = function() return state.initialised and state.current_session_path ~= nil end,
    producer_id      = function() return producer_id end,
    current_id       = function() return state.current_session_id end,
    current_path     = function() return state.current_session_path end,
    finish_after_flush = finish_after_flush,
  }

  if test_hooks then
    -- Internal handle for the test escape-hatch module only. Production
    -- code must not reach for this; it exists so the test surface can
    -- live in a separate module without duplicating private helpers.
    actor._internals = {
      state              = state,
      persist_envelope   = function(entry)
        local saved = event.decode(entry)
        persist_envelope(entry, saved and saved.kind)
      end,
      do_shutdown        = do_shutdown,
      reset_state        = function()
        local closed, err = close_session_file()
        if not closed then return nil, err end
        persistence_error = nil
        state.pending = {}
        state.current_session_id    = nil
        state.current_session_path  = nil
        state.should_prune_session  = true
        state.initialised           = false
        state.shutting_down         = false
      end,
    }
  end
  return actor
end

-- A config can allocate the opening identity before initializing its actors.
return { new = new, new_resume_id = uuid_v4 }
