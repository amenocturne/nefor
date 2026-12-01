-- lua/libs/sessions/init.lua — session-management actor.
--
-- Owns session knowledge: id, on-disk jsonl path, persistence of bus
-- traffic, in-process resume. Filtering replay traffic is the consumer
-- plugin's concern; sessions broadcasts every recorded step-origin
-- entry to its original target on resume.
--
-- The explicit test-only escape-hatch module (`require("sessions.test")`)
-- lives under `tests/lua/sessions/test.lua` and is on package.path only
-- in the Rust test harness.
--
-- ## Public bus protocol
--
-- Control events. None are persisted (anything whose body.kind
-- starts with `sessions.` is dropped from disk).
--
--   sessions.session_start { session_id, from_resume?, request_id?, resume_id? }
--   sessions.session_end   { session_id }
--   sessions.transition_failed { operation, request_id?, session_id?, message, resume_id? }
--   sessions.resume_loading { session_id, request_id? }
--   sessions.replay.start   { session_id, request_id?, count }
--   sessions.replay.progress { session_id, request_id?, replayed, total }
--   sessions.replay.end     { session_id, request_id? }
--   sessions.resume_done    { session_id, request_id?, replayed, resume_id }
--     ↑ emitted
--
--   sessions.resume_request { session_id }
--   sessions.new_request    { }
--     ↑ consumed
--
-- ## Replay window
--
-- Replay uses short `replay.start` / `replay.end` frames around each bounded
-- chunk. The broker may dispatch live traffic between chunks without marking
-- it as replay. Within a chunk, the frame and replayed entries are appended
-- synchronously and retain exact positional provenance.
--
-- ## On-disk path
--
-- The composition supplies the selected root to `new` before
-- activating the returned actor. Path: `<sessions-root>/<id>.jsonl`.

local action_protocol = require("nefor.action_protocol")
local tool_protocol = require("nefor.tool_protocol")
local conversation_protocol = require("nefor.conversation_protocol")
local chat_protocol = require("nefor.chat_protocol")
local actor_protocol = require("nefor.actor_protocol")
local session_protocol = require("nefor.session_protocol")
local json_decode = require("core.json_decode")
local json = nefor.json
local event = require("core.event")

-- Lifecycle commands, failure notices and chunk framing only take effect on live delivery.
-- Completion markers can still be replayed; consumers match the opening ID.
local live_only = {
  [session_protocol.new_requested.kind] = true,
  [session_protocol.resume_requested.kind] = true,
  [session_protocol.flush_requested.kind] = true,
  [session_protocol.transition_failed.kind] = true,
  [actor_protocol.shutdown.kind] = true,
  [session_protocol.replay_start.kind] = true,
  [session_protocol.replay_end.kind] = true,
}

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

local function new(options, test_hooks)
  local sessions_dir = type(options) == "table" and options.root
  if type(sessions_dir) ~= "string" or sessions_dir == "" then
    return nil, { code = "invalid_sessions_config", message = "sessions.new: root must be a non-empty string" }
  end

  local state = {
    ---@type string|nil
    current_session_id   = nil,
    ---@type string|nil
    current_session_path = nil,
    ---@type file*|nil
    current_session_file = nil,

    -- True when the active session has nothing worth keeping; flipped
    -- false when a real user submit is persisted. Startup-only sessions
    -- never open a file, so crashes/restarts do not leave empty logs.
    should_prune_session = true,

    initialised = false,

    -- Replay-window flag — flipped by receive_msg when our own
    -- `sessions.replay.start` / `sessions.replay.end` markers re-enter
    -- through the bus. While true, `persist_envelope` drops everything:
    -- pure-Lua actors may emit derived envelopes during replay-driven
    -- state rebuild, and persisting those would duplicate state on the
    -- next resume. The rule is "persist live traffic only."
    reading_history = false,

    -- Monotonic owner token for cooperative replay continuations. Session
    -- switches and shutdown invalidate queued work before touching files.
    replay_generation = 0,
    ---@type string|nil
    replay_session_id = nil,
    ---@type file*|nil
    replay_file = nil,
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

    local fh, err = io.open(path, "a")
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
    local fh, err, had_content =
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
    state.should_prune_session = not had_content
    return fh
  end

  local function send_control(body)
    nefor.engine.send(json.encode({
      type = "event",
      from = "sessions",
      ts   = nefor.engine.now(),
      body = body,
    }))
  end

  persistence_failed = function(message)
    if persistence_error then return end
    persistence_error = { code = "persistence_failed", message = tostring(message) }
    send_control(session_protocol.persistence_failed {
      session_id = state.current_session_id, message = tostring(message),
    })
  end

  -- Persistence keeps semantic facts and provenance, never a frontend catalog.
  ---@param entry { ts: string?, origin: string?, target: string?, payload: string }
  local function persist_envelope(entry)
    -- Drop everything inside the replay window. Pure-Lua actors process
    -- replayed envelopes (via bus.on_event) and may emit derived ones —
    -- persisting those would duplicate state on next resume. The window
    -- is bounded by `sessions.replay.start` / `sessions.replay.end`,
    -- which receive_msg uses to toggle `reading_history`. The markers
    -- themselves fall through to the `sessions.*` filter below.
    if state.reading_history then return end

    -- Drop sessions.* control events. They're starter-internal lifecycle
    -- signals, not session content.
    local ok, decoded = pcall(json_decode.owned, entry.payload)
    if ok and type(decoded) == "table" and type(decoded.body) == "table" then
      local kind = decoded.body.kind
      if action_protocol.is_transport(kind) or kind == "basic-tools.file.assess"
          or kind == "basic-tools.file.execute" or kind == "basic-tools.file.detach"
          or kind == "tool.file_allowed" then return end
      if kind == tool_protocol.registered.kind or (type(kind) == "string" and tool_protocol.has_addressed_kind(kind, tool_protocol.registered)) then return end
      if kind == tool_protocol.advertise.kind or (type(kind) == "string" and tool_protocol.has_addressed_kind(kind, tool_protocol.advertise)) then
        for _, schema in ipairs(decoded.body.tools or {}) do schema.display = nil end
        entry = { ts = entry.ts, origin = entry.origin, target = entry.target, payload = json.encode(decoded) }
      end
      if type(kind) == "string" and kind:sub(1, 9) == "sessions." then return end
      -- Permission mode is process/session-scoped runtime authority, not
      -- conversation history. Persisting either the request or the gate's UI
      -- announcement lets a later replay project stale authority that the fresh
      -- gate process does not hold.
      if kind == tool_protocol.set_mode.kind or kind == tool_protocol.mode_changed.kind then return end
      -- Rejected recorded facts can diagnose after the replay frame has closed.
      -- Diagnostics are observable on the bus but are not conversation history.
      if kind == conversation_protocol.diagnostic.kind then return end
      -- The detached-result notice is live-only; the request outcome is recorded separately.
      if kind == chat_protocol.error_appended.kind and decoded.body.non_terminal == true then return end
      if type(kind) == "string" and kind:sub(1, 13) == "conversation." then
        local canonical = kind == conversation_protocol.fact_recorded.kind
          and decoded.body.duplicate ~= true
        if not canonical then return end
      end
      if type(kind) == "string" and kind:match("^conversation%.usage%.") then return end
    end

    local is_user_submit = ok
        and type(decoded) == "table"
        and type(decoded.body) == "table"
        and decoded.body.kind == chat_protocol.submitted.kind

    if not state.current_session_file and not is_user_submit then return end
    local fh = ensure_current_session_file()
    if not fh then return end

    local row = {
      ts      = entry.ts or nefor.engine.now(),
      origin  = entry.origin or "unknown",
      payload = entry.payload,
    }
    if entry.target then row.target = entry.target end

    local written, write_error = fh:write(json.encode(row) .. "\n")
    local flushed, flush_error = fh:flush()
    if not written or not flushed then
      persistence_failed(write_error or flush_error)
      return
    end

    if is_user_submit then
      state.should_prune_session = false
    end
  end

  -- Resume is a one-pass cooperative scan. Progress is file-byte progress,
  -- measured from the reader cursor, so no synchronous counting pre-pass is
  -- needed and malformed/plugin-origin rows still advance the denominator.
  local REPLAY_CHUNK_BYTES = 256 * 1024
  local REPLAY_CHUNK_ENTRIES = 64
  local MAX_PROGRESS_UPDATES = 100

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

  local function cancel_replay()
    if state.replay_file then
      state.replay_file:close()
      state.replay_file = nil
    end
    state.reading_history = false
    state.replay_session_id = nil
    state.replay_generation = state.replay_generation + 1
  end

  -- The reader and sampled size are acquired before activation. Once activated,
  -- a fault leaves the selected session in place, with reconstruction incomplete.
  local function begin_replay(fh, total, session_id, request_id, resume_id, report_progress, generation, finish)
    state.replay_session_id = session_id
    state.replay_file = fh

    local function fail(message)
      cancel_replay()
      transition_failed("resume", request_id, session_id,
        "Session reconstruction is incomplete: " .. tostring(message), resume_id)
    end

    local function cursor()
      local offset, err = fh:seek()
      if offset == nil then fail("reader seek failed: " .. tostring(err)) end
      return offset
    end

    local progress_step = math.max(1, math.ceil(total / MAX_PROGRESS_UPDATES))
    local next_progress = progress_step
    local delivered = 0

    local function step()
      if generation ~= state.replay_generation then
        return
      end

      local chunk_start = cursor()
      if chunk_start == nil then return end
      local replayed_entries = 0
      local replay_entries = {}
      while replayed_entries < REPLAY_CHUNK_ENTRIES do
        local offset = cursor()
        if offset == nil then return end
        if offset >= total then break end

        local line, read_error = fh:read("*l")
        if line == nil then
          fail(read_error and ("reader failed: " .. tostring(read_error))
            or "unexpected EOF before sampled session size")
          return
        end

        local after = cursor()
        if after == nil then return end
        if after <= offset or after > total then
          fail("session file changed or reader made no progress")
          return
        end

        if line:sub(1, 12) ~= [[{"_session":]] then
          local ok, decoded = pcall(json.decode, line)
          if ok and type(decoded) == "table" and decoded.origin == "step"
              and type(decoded.payload) == "string" then
            local saved = event.decode(decoded)
            if not (saved and live_only[saved.kind]) then
              replay_entries[#replay_entries + 1] = decoded
              replayed_entries = replayed_entries + 1
            end
          end
        end

        if after - chunk_start >= REPLAY_CHUNK_BYTES then break end
      end

      local replayed = cursor()
      if replayed == nil then return end
      local complete = replayed >= total
      local progress_due = report_progress and replayed >= next_progress and replayed < total

      -- Each replay chunk gets its own positional replay frame. Live traffic
      -- can run between continuations without inheriting replay provenance.
      -- The byte budget is checked at record boundaries: replay remains
      -- lossless for valid JSONL, so one unusually large record may make a
      -- single chunk larger than REPLAY_CHUNK_BYTES.
      send_control(session_protocol.replay_start {
        session_id = session_id, request_id = request_id,
        count = total,
      })
      for _, decoded in ipairs(replay_entries) do
        nefor.engine.send(decoded.payload, decoded.target)
        delivered = delivered + 1
      end
      send_control(session_protocol.replay_end {
        session_id = session_id, request_id = request_id,
      })

      if progress_due then
        send_control(session_protocol.replay_progress {
          session_id = session_id, request_id = request_id,
          replayed = replayed, total = total,
        })
        next_progress = replayed + progress_step
      end

      if complete then
        fh:close()
        state.replay_file = nil
        finish(delivered)
        return
      end
      nefor.engine.defer(step)
    end

    nefor.engine.defer(step)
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

  transition_failed = function(operation, request_id, session_id, message, resume_id)
    send_control(session_protocol.transition_failed {
      operation = operation,
      request_id = request_id,
      session_id = session_id,
      message = message or "Failed to acquire the requested session.",
      resume_id = resume_id,
    })
  end

  ---@param target_session_id string
  ---@param show_loading boolean|nil
  ---@param request_id string|nil
  ---@param resume_id string|nil Opening identity supplied by the startup composition, if already allocated.
  local function do_resume(target_session_id, show_loading, request_id, resume_id)
    if show_loading == nil then show_loading = true end

    local acquired
    if state.current_session_id == target_session_id and state.current_session_path then
      acquired = { ok = true, path = state.current_session_path }
    else
      local error_message
      acquired, error_message = acquire_session("resume", target_session_id)
      if not acquired then
        transition_failed("resume", request_id, target_session_id, error_message, resume_id)
        return nil
      end
    end

    -- Hold the actual reader (not just an existence probe) before activation.
    local reader, read_error = io.open(acquired.path, "r")
    local total
    if reader then total, read_error = file_size(reader) end
    if not reader or total == nil then
      if reader then reader:close() end
      transition_failed("resume", request_id, target_session_id,
        "Failed to acquire session reader: " .. tostring(read_error), resume_id)
      return nil
    end
    local fh, err, had_content = open_session_file(acquired.path, target_session_id)
    if not fh then
      reader:close()
      if nefor.log then nefor.log.error("sessions.resume: failed to open session file", {
        path = acquired.path, error = err,
      }) end
      transition_failed("resume", request_id, target_session_id, tostring(err), resume_id)
      return nil
    end
    cancel_replay()
    if state.current_session_id then
      send_control(session_protocol.session_end { session_id = state.current_session_id })
    end
    close_and_prune_if_empty()
    state.current_session_id = target_session_id
    state.current_session_path = acquired.path
    state.current_session_file = fh
    state.should_prune_session = not had_content

    resume_id = resume_id or uuid_v4()
    send_control(session_protocol.session_start {
      session_id = target_session_id, from_resume = true, request_id = request_id, resume_id = resume_id,
    })
    if show_loading then
      send_control(session_protocol.resume_loading { session_id = target_session_id, request_id = request_id })
    end
    local generation = state.replay_generation
    begin_replay(reader, total, target_session_id, request_id, resume_id, show_loading, generation, function(replayed)
      if generation ~= state.replay_generation then return end
      state.replay_session_id = nil
      send_control(session_protocol.resume_ended {
        session_id = target_session_id, request_id = request_id,
        replayed = replayed, resume_id = resume_id,
      })
    end)
    return target_session_id
  end

  local function do_new(request_id)
    local id = uuid_v4()
    local acquired, error_message = acquire_session("create", id)
    if not acquired then
      transition_failed("new", request_id, nil, error_message)
      return nil
    end
    cancel_replay()
    if state.current_session_id then
      send_control(session_protocol.session_end { session_id = state.current_session_id })
    end
    close_and_prune_if_empty()
    state.current_session_id = id
    state.current_session_path = acquired.path
    send_control(session_protocol.session_start { session_id = id, request_id = request_id })
    return id
  end

  local function do_shutdown()
    cancel_replay()
    state.reading_history = false
    send_control(session_protocol.session_end { session_id = state.current_session_id })
    close_and_prune_if_empty()
  end

  ---@param target_session_id string|nil
  ---@param request_id string|nil
  ---@param resume_id string|nil
  local function do_init(target_session_id, request_id, resume_id)
    if state.initialised then
      if nefor.log then
        nefor.log.warn("sessions.init: already initialised; ignoring", {
          session_id = state.current_session_id,
        })
      end
      return state.current_session_id
    end

    state.initialised = true

    if target_session_id and target_session_id ~= "" then
      local resumed = do_resume(target_session_id, false, request_id, resume_id)
      if not resumed then state.initialised = false end
      return resumed
    end

    local id = uuid_v4()
    local acquired = acquire_session("create", id)
    if not acquired then
      state.initialised = false
      return nil
    end
    state.current_session_id = id
    state.current_session_path = acquired.path
    state.current_session_file = nil
    state.should_prune_session = true
    send_control(session_protocol.session_start { session_id = id })
    if nefor.log then nefor.log.info("sessions.init: session opened", { session_id = id, path = acquired.path }) end
    return id
  end

  -- receive_msg — runtime-driven inbound handler.
  ---@param entry { ts: string?, origin: string?, target: string?, payload: string }
  local function receive_msg(entry, before_attachment)
    local payload = entry.payload
    if type(payload) ~= "string" or payload == "" then return end

    local ok, decoded = pcall(json_decode.owned, payload)
    if not ok or type(decoded) ~= "table" or type(decoded.body) ~= "table" then return end
    local kind = decoded.body.kind

    -- Lifecycle: synthesized engine shutdown.
    if kind == actor_protocol.shutdown.kind then
      do_shutdown()
      return
    end

    -- Resume to a specific session id.
    if kind == session_protocol.resume_requested.kind then
      if before_attachment then return end
      local target = decoded.body.session_id
      if type(target) == "string" and target ~= "" then
        do_resume(target, nil, decoded.body.request_id)
      end
      return
    end

    -- Mint a fresh session.
    if kind == session_protocol.new_requested.kind then
      if before_attachment then return end
      do_new(decoded.body.request_id)
      return
    end

    -- Replay-window markers — flip the persistence-skip flag. The
    -- marker emissions are sessions's own (via send_control in do_resume);
    -- they round-trip through the bus and arrive here on a later tick,
    -- which is exactly when the persistence handler needs the flag set
    -- to drop derived emissions from pure-Lua actors processing the
    -- replay. Markers themselves are not persisted (sessions.* filter
    -- below).
    if kind == session_protocol.replay_start.kind then
      state.reading_history = true
      return
    end
    if kind == session_protocol.replay_end.kind then
      state.reading_history = false
      return
    end

    if kind == session_protocol.flush_requested.kind then
      if before_attachment then return end
      if state.current_session_file then
        local ok, err = state.current_session_file:flush()
        if not ok then persistence_failed(err) end
      elseif not persistence_error then
        persistence_failed("No session transcript was opened for the request")
      end
      send_control(session_protocol.flush_done {
        request_id = decoded.body.request_id, session_id = state.current_session_id,
        error = persistence_error,
      })
      return
    end

    -- Drop sessions.* control events from persistence.
    if type(kind) == "string" and kind:sub(1, 9) == "sessions." then return end

    -- Everything else: persist.
    persist_envelope(entry)
  end

  local actor = {
    -- actor contract
    name        = "sessions",
    receive_msg = receive_msg,

    -- public Lua API
    init             = do_init,
    resume           = do_resume,
    new              = do_new,
    ready            = function() return state.initialised and state.current_session_id ~= nil and state.replay_session_id == nil end,
    current_id       = function() return state.current_session_id end,
    current_path     = function() return state.current_session_path end,
    -- handle_shutdown is a no-op now: the actor.lua runtime synthesizes
    -- an engine.shutdown wire envelope and our receive_msg handles it.
    handle_shutdown  = function() end,
  }

  if test_hooks then
    -- Internal handle for the test escape-hatch module only. Production
    -- code must not reach for this; it exists so the test surface can
    -- live in a separate module without duplicating private helpers.
    actor._internals = {
      state              = state,
      persist_envelope   = persist_envelope,
      do_resume          = do_resume,
      do_new             = do_new,
      do_shutdown        = do_shutdown,
      uuid_v4            = uuid_v4,
      current_sessions_root = function() return sessions_dir end,
      reset_state        = function()
        close_session_file()
        persistence_error = nil
        state.current_session_id    = nil
        state.current_session_path  = nil
        state.should_prune_session  = true
        state.initialised           = false
        state.reading_history      = false
        cancel_replay()
      end,
    }
  end
  return actor
end

-- A config can allocate the opening identity before initializing its actors.
return { new = new, new_resume_id = uuid_v4 }
