-- lua/libs/sessions/init.lua — session-management actor.
--
-- Owns session knowledge: id, on-disk jsonl path, persistence of bus
-- traffic, and cold startup resume. A resume reads the journal once and
-- publishes it as the start of the log (`init_import`); actors fold those rows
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

local conversation_protocol = require("nefor.conversation_protocol")
local chat_protocol = require("nefor.chat_protocol")
local session_protocol = require("nefor.session_protocol")
local json = nefor.json
local event = require("core.event")
local replay = require("libs.sessions.replay")

do
  local addr_byte = string.byte(tostring({}):sub(-2, -2)) or 0
  math.randomseed((os.time() * 1000) + math.floor((os.clock() or 0) * 1e6) + addr_byte)
end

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

  local finalize_session = options.finalize_on_private_shutdown == true
  local record_actions = options.record_action_drain
  local record_drain = finalize_session or record_actions
  local observe_flushed_tool_row = options.observe_flushed_tool_row
  if type(observe_flushed_tool_row) ~= "function" then observe_flushed_tool_row = nil end
  local identify_opening = observe_flushed_tool_row or finalize_session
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

  ---@param path string
  local function ensure_dir(path)
    -- Best-effort recursive mkdir via the Rust binding. Idempotent on
    -- EEXIST; any permission error surfaces on the next io.open the
    -- writer attempts (the return value here is intentionally ignored —
    -- the next write is the source of truth on success).
    nefor.fs.mkdir_p(path)
  end

  ---@param path string
  ---@param session_id string
  ---@return file*|nil, string|nil
  local function open_session_file(path, session_id)
    local probe = io.open(path, "r")
    local has_content = false
    if probe then
      has_content = (probe:read("*l") or "") ~= ""
      probe:close()
    end

    local fh, err
    if record_drain then fh, err = nefor.fs.open_append(path)
    else fh, err = io.open(path, "a") end
    if not fh then return nil, tostring(err) end

    if not has_content then
      local header_line = json.encode({
        _session   = true,
        session_id = session_id,
        started_at = nefor.engine.now(),
      })
      local written, write_error = fh:write(header_line .. "\n")
      local flushed, flush_error = fh:flush()
      if not written or not flushed then
        fh:close()
        return nil, tostring(write_error or flush_error)
      end
    end

    return fh, nil, has_content
  end

  local function close_session_file()
    if state.current_session_file then
      pcall(state.current_session_file.close, state.current_session_file)
      state.current_session_file = nil
    end
  end

  -- The live prefix for the generation's first opening, once.
  local function take_boot_prefix()
    local prefix = state.boot_pending or {}
    state.boot_pending = nil
    return prefix
  end

  local function close_and_prune_if_empty()
    close_session_file()
    if state.should_prune_session and state.current_session_path then
      pcall(os.remove, state.current_session_path)
      local id = state.current_session_id
      if id and sessions_dir then
        pcall(nefor.fs.remove_dir_all, sessions_dir .. "/" .. id)
      end
    end
    state.should_prune_session = true
    state.pending = {}
    persistence_error = nil
  end

  local function session_file_exists(path)
    local fh = io.open(path, "r")
    if fh then
      fh:close()
      return true
    end
    return false
  end

  local function ensure_current_session_file()
    if state.current_session_file then return state.current_session_file end
    if not state.current_session_path then return nil end
    if sessions_dir then ensure_dir(sessions_dir) end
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

  local function encode_control(env, writer_opening_id)
    local body = env.body
    if body.kind == session_protocol.session_start.kind and writer_opening_id then
      body.writer_opening_id = writer_opening_id
      local ok, enriched = pcall(function()
        local wire = json.encode(env)
        if nefor.engine.check_frame(wire) then return wire end
      end)
      if ok and enriched then return enriched end
      -- Never increase the required start frame beyond the admission limit.
      body.writer_opening_id = nil
    end
    return json.encode(env)
  end

  local function send_control(body)
    nefor.engine.send(encode_control(control_envelope(body), state.writer_opening_id))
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
    if not ok then return nil, line end
    return fh:write(line .. "\n")
  end

  -- Emit evidence for the exact rows just written, not the current logical
  -- conversation or an independently requested generic flush. This callback
  -- is private composition code; it cannot change the writer's outcome.
  local function observe_flushed_rows(rows, session_id, opening_id)
    if not observe_flushed_tool_row or not opening_id then return end
    for _, row in ipairs(rows) do
      if row.origin == "step" and row.target == nil and not row.historical then
        local saved = event.decode(row)
        local env = saved and saved.decoded
        local body = env and env.body
        local fact = body and body.event
        if env and env.from == "conversation-manager" and env.replay ~= true
            and body.kind == conversation_protocol.fact_recorded.kind and body.duplicate == false
            and body.session_id == session_id and type(fact) == "table"
            and (fact.kind == "tool_result_recorded" and fact.allocation == "continuation"
              or fact.kind == "message_completed")
            and type(fact.event_id) == "string" and fact.event_id ~= ""
            and math.type(fact.sequence) == "integer" and fact.sequence > 0 then
          pcall(observe_flushed_tool_row, {
            session_id = session_id, opening_id = opening_id,
            event_id = fact.event_id, sequence = fact.sequence, conversation_id = fact.conversation_id,
          })
        end
      end
    end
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
    observe_flushed_rows(pending, state.current_session_id, state.writer_opening_id)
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
    if action == "resume" then
      if not session_file_exists(path) then
        return nil, string.format("session '%s' does not exist", session_id)
      end
    elseif action == "create" then
      if nefor.fs.exists(path) or nefor.fs.exists(sessions_dir .. "/" .. session_id) then
        return nil, string.format("session '%s' already exists", session_id)
      end
      ensure_dir(sessions_dir)
    else
      return nil, "unknown session operation"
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

  local function decode_jsonl_row(line, index)
    if line:sub(-1) ~= "\n" then error("unterminated session JSONL line " .. index, 0) end
    local decoded, row = pcall(json.decode, line)
    if not decoded then error("invalid JSON at session line " .. index, 0) end
    return row
  end

  local function read_import(reader, total, target_session_id, validate_import, verify_append)
    local ok, snapshot = pcall(function()
      -- The append-only writer assumes a complete, newline-terminated prefix.
      local journal = verify_append and {}
      local function read_row(index)
        local line = reader:read("*L")
        if not line then error("cannot read session JSONL line " .. index, 0) end
        if journal then journal[index] = line end
        return decode_jsonl_row(line, index)
      end
      local header = read_row(1)
      if type(header) ~= "table" or header._session ~= true or header.session_id ~= target_session_id then
        error("invalid session header", 0)
      end
      local rows, offset = {}, assert(reader:seek())
      local json_null = json.decode("null")
      while offset < total do
        local index = #rows + 1
        local row = read_row(index + 1)
        local valid, err = pcall(nefor.engine.check_log_entry, row)
        if not valid then error(("invalid session row at line %d: %s"):format(index + 1, err), 0) end
        local target = row.target
        if target == json_null then target = nil end
        rows[index] = { ts = row.ts, origin = row.origin, target = target, payload = row.payload }
        offset = assert(reader:seek())
      end
      assert(offset == total, "session file changed during import")
      validate_import(rows)
      return { rows = rows, journal = journal }
    end)
    if not ok then return nil, "Session import failed: " .. tostring(snapshot) end
    return snapshot
  end

  -- Check a selection without changing the open writer or publishing anything.
  -- The replacement engine imports it afresh before publishing live events.
  local function check_import(target_session_id, validate_import)
    local acquired, err = acquire_session("resume", target_session_id)
    if not acquired then return err end
    local reader, read_error = io.open(acquired.path, "r")
    if not reader then return "Failed to acquire session reader: " .. tostring(read_error) end
    local total, size_error = file_size(reader)
    if not total then
      reader:close()
      return "Failed to acquire session reader: " .. tostring(size_error)
    end
    local _, import_error = read_import(reader, total, target_session_id, validate_import)
    reader:close()
    return import_error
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

    local acquired, error_message = acquire_session("resume", target_session_id)
    if not acquired then
      reject(error_message)
      return nil
    end

    -- Hold the actual reader (not just an existence probe) before activation.
    local reader, read_error = io.open(acquired.path, "r")
    local total
    if reader then total, read_error = file_size(reader) end
    if not reader or total == nil then
      if reader then reader:close() end
      reject("Failed to acquire session reader: " .. tostring(read_error))
      return nil
    end
    local writer_opening_id = identify_opening and uuid_v4() or nil
    resume_id = resume_id or uuid_v4()
    local import_start, import_done
    local snapshot, import_error = read_import(reader, total, target_session_id, function(rows)
      validate_import(rows)
      local opening = control_envelope(session_protocol.session_start {
        session_id = target_session_id, from_resume = true, request_id = request_id, resume_id = resume_id,
        from_import = true,
      })
      local done = control_envelope(session_protocol.resume_ended {
        session_id = target_session_id, request_id = request_id, replayed = #rows, resume_id = resume_id,
      })
      import_start = encode_control(opening, writer_opening_id)
      import_done = encode_control(done)
      if prepare_import then prepare_import(rows, opening, done, json.decode("null")) end
    end, true)
    reader:close()
    if not snapshot then
      reject(import_error)
      return nil
    end
    local fh, err = nefor.fs.open_verified_append(acquired.path, snapshot.journal)
    snapshot.journal = nil
    if not fh then
      if nefor.log then nefor.log.error("sessions.resume: failed to open session file", {
        path = acquired.path, error = err,
      }) end
      reject(tostring(err))
      return nil
    end
    local saved_count = #snapshot.rows
    if saved_count > 0 then
      local ok, position = pcall(nefor.engine.publish, snapshot.rows)
      if not ok then
        fh:close()
        reject("Session import failed: " .. tostring(position))
        return nil
      end
      if position ~= saved_count then
        fh:close()
        error("Session resume must publish to an empty bus", 0)
      end
    end
    local function activate()
      state.current_session_id = target_session_id
      state.current_session_path = acquired.path
      state.writer_opening_id = writer_opening_id
      state.current_session_file = fh
      state.should_prune_session = false
      -- Live rows that preceded activation belong to this opening, in log
      -- order, before its opening facts.
      local prefix = take_boot_prefix()
      if #prefix > 0 and not persistence_error then
        local written, write_error = write_rows(fh, prefix)
        if written then
          observe_flushed_rows(prefix, target_session_id, writer_opening_id)
        else
          persistence_failed(write_error)
        end
      end
      nefor.engine.send(import_start)
      nefor.engine.send(import_done)
    end
    if defer_activation then
      -- Keep the writer and opening facts inactive until the composition
      -- has installed its readers and settled its startup prerequisites.
      defer_activation(activate, function() fh:close() end)
    else
      activate()
    end
    return target_session_id, saved_count
  end

  local function do_shutdown()
    state.shutting_down = true
    -- Under private finalization the end row was already offered at cutoff;
    -- ingress is closed by the time this notification runs.
    if state.current_session_id and not finalize_session then
      send_control(session_protocol.session_end { session_id = state.current_session_id })
    end
    -- The broker still drains the canonical tail, including session_end,
    -- after this private lifecycle callback. The writer flushes each append.
    if state.should_prune_session then close_and_prune_if_empty() end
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
      local resumed, saved_count = open_saved(target_session_id, request_id, resume_id, validate_import, prepare_import, defer_activation)
      if not resumed then state.initialised = false end
      return resumed, saved_count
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
    state.writer_opening_id = identify_opening and uuid_v4() or nil
    state.current_session_file = nil
    state.should_prune_session = true
    -- Written with the first submit, like every row before it.
    state.pending = take_boot_prefix()
    send_control(session_protocol.session_start { session_id = id, request_id = request_id })
    if nefor.log then nefor.log.info("sessions.init: session opened", { session_id = id, path = acquired.path }) end
    return id
  end

  local ordinary_through = 0

  if record_drain then
    local register = finalize_session
      and assert(nefor.engine.on_private_session_finalize, "session finalization requires the private executor role")
      or assert(nefor.engine.on_recorded_action_drain, "action drain requires the owned Lua executor")
    register(function(after)
      local fh, path = state.current_session_file, state.current_session_path
      local session_id, opening = state.current_session_id, state.writer_opening_id
      local function same_active_writer()
        return fh ~= nil and fh == state.current_session_file and path == state.current_session_path
          and not persistence_error
          and not state.shutting_down and session_id == state.current_session_id
          and opening == state.writer_opening_id
      end
      local bound = after == ordinary_through and same_active_writer()
      local function record(entries)
        if not record_actions then
          return true -- No Actions persistence was selected by composition.
        end
        -- An opening that never committed a journal has no file to extend;
        -- finalization then confirms the explicit no-journal outcome.
        if fh == nil and state.current_session_file == nil and state.should_prune_session
            and not persistence_error and not state.shutting_down and session_id == state.current_session_id then
          return true
        end
        if not bound or not same_active_writer() then return false end
        local ok, err = fh:check_path(path)
        if not ok then
          -- A missing writer may decline admission. A writer whose path was
          -- replaced is persistence uncertainty, not a harmless decline.
          persistence_error = { code = "persistence_failed", message = tostring(err) }
          error("drain journal identity unconfirmed: " .. tostring(err), 0)
        end
        if entries == nil then return true end
        -- The host verified broker positions; journal byte offsets are independent.
        -- No control messages, observers or session selection from this private fold.
        ok, err = write_rows(fh, entries)
        if ok then ok, err = fh:sync(path) end
        if not ok then
          persistence_error = { code = "persistence_failed", message = tostring(err) }
          return false
        end
        return true
      end
      if not finalize_session then return record end
      local function finalize()
        local function unconfirmed(why)
          error("Sessions finalization incomplete: " .. why, 0)
        end
        if after ~= ordinary_through then
          unconfirmed(("Sessions folded through %d, cutoff is %d"):format(ordinary_through, after))
        end
        if persistence_error then unconfirmed("persistence failed: " .. tostring(persistence_error.message)) end
        if state.shutting_down then unconfirmed("Sessions was already shutting down") end
        -- No journal has been committed for this opening. Do not invent an end
        -- or claim a journal sync for a session that never accepted a submit.
        if not fh and state.should_prune_session then
          state.shutting_down = true
          close_and_prune_if_empty()
          return false -- Explicitly no committed journal; distinct from a missing response.
        end
        assert(bound and same_active_writer() and opening and not state.should_prune_session,
          "Sessions finalization incomplete: no committed writer at cutoff")
        assert(fh:check_path(path))
        -- Sessions authors its own end row; the engine stores it unchanged.
        local row = nefor.json.encode(control_envelope(session_protocol.session_end { session_id = session_id }))
        return row, function(entries)
          if not same_active_writer() or not fh:check_path(path) then return false end
          local ok, err = write_rows(fh, entries)
          if ok then ok, err = fh:sync(path) end
          if not ok then
            persistence_error = { code = "persistence_failed", message = tostring(err) }
            return false
          end
          state.shutting_down = true
          return true
        end
      end
      return record, finalize
    end)
  end

  -- receive_msg — runtime-driven inbound handler.
  ---@param entry { ts: string?, origin: string?, target: string?, payload: string }
  local function receive_msg(entry, before_attachment, index)
    -- Saved rows are already in the journal; there is nothing to decode.
    if entry.historical then
      if index == ordinary_through + 1 then ordinary_through = index end
      return
    end
    local saved = event.decode(entry)
    local kind = saved and saved.kind
    persist_envelope(entry, kind)
    if index == ordinary_through + 1 then ordinary_through = index end
    if not saved then return end
    local decoded = saved.decoded

    if kind == session_protocol.flush_requested.kind then
      if before_attachment then return end
      -- NCP ingress republishes a broadcast, even if a plugin claims to be example.
      -- Only the composition can target the recorder on the ordered bus.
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
    read_fold_index = record_drain,

    -- public Lua API
    init             = do_init,
    check_import     = check_import,
    -- On success return the session ID and the number of saved bus rows.
    init_import      = function(id, request_id, resume_id, validate_import, prepare_import, defer_activation)
      assert(type(validate_import) == "function", "init_import requires a session import validator")
      return do_init(id, request_id, resume_id, validate_import, prepare_import, defer_activation)
    end,
    ready            = function() return state.initialised and state.current_session_path ~= nil end,
    producer_id      = function() return producer_id end,
    writer_opening     = function() return state.writer_opening_id end,
    current_id       = function() return state.current_session_id end,
    current_path     = function() return state.current_session_path end,
    handle_shutdown = do_shutdown,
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
      do_resume          = do_resume,
      do_new             = do_new,
      do_shutdown        = do_shutdown,
      uuid_v4            = uuid_v4,
      current_sessions_root = function() return sessions_dir end,
      reset_state        = function()
        close_session_file()
        persistence_error = nil
        state.pending = {}
        state.current_session_id    = nil
        state.current_session_path  = nil
        state.writer_opening_id     = nil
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
