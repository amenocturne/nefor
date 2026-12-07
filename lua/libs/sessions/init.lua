-- lua/libs/sessions/init.lua — session-management actor.
--
-- Owns session knowledge: id, on-disk jsonl path, persistence of bus
-- traffic, and cold startup resume. Recording and history delivery are
-- separate: the writer receives raw entries; resume still feeds the
-- existing reconstruction handlers only their supported inputs.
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
--   sessions.resume_loading { session_id, request_id?, resume_id }
--   sessions.replay.start   { session_id, request_id?, resume_id, count, source_producer_id? }
--   sessions.replay.progress { session_id, request_id?, resume_id, replayed, total }
--   sessions.replay.end     { session_id, request_id?, resume_id }
--   sessions.resume_done    { session_id, request_id?, replayed, resume_id }
--     ↑ emitted
--
--     ↓ consumes the targeted writer flush request
--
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
local json = nefor.json
local event = require("core.event")
local replay = require("libs.sessions.replay")
local images = require("libs.conversation-manager.image-occurrences")

-- Lifecycle commands, failure notices and chunk framing only take effect on live delivery.
-- Completion markers can still be replayed; consumers match the opening ID.
local live_only = {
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

-- Stable across opens in this Lua VM, where the action and run producers live.
local producer_id = uuid_v4()

-- Temporary reconstruction projection: the old persistence selection is
-- applied only when reading. Sending every row through ordinary engine.send
-- is not a safe import: current live routing would restamp saved entries and
-- not all recipients can fold arbitrary historical rows. This never governs
-- disk membership.
local function reconstructive_payload(saved)
  if not saved then return false end
  local decoded, kind = saved.decoded, saved.kind
  if live_only[kind] then return false end
  -- Earlier completion IDs are harmless; existing consumers correlate them.
  if kind == session_protocol.resume_ended.kind then return true end
  if images.is_image_append(decoded.body) or images.is_action_image(decoded.body) or images.is_action_request(decoded.body) then return true end
  if kind == conversation_protocol.fact_rejected.kind and decoded.body.image_acceptance then return true end
  if action_protocol.is_transport(kind) then return end
  if kind == tool_protocol.registered.kind or (type(kind) == "string" and tool_protocol.has_addressed_kind(kind, tool_protocol.registered)) then return end
  if type(kind) == "string" and kind:sub(1, 9) == "sessions." then return end
  -- A fresh gate must not inherit historical authority from these rows.
  if kind == tool_protocol.set_mode.kind or kind == tool_protocol.mode_changed.kind then return end
  -- Rejected recorded facts can diagnose after the replay frame has closed.
  -- Diagnostics are observable on the bus but are not conversation history.
  if kind == conversation_protocol.diagnostic.kind then return end
  -- Do not project detached notices into the reconstructed transcript here.
  if kind == chat_protocol.error_appended.kind and decoded.body.non_terminal == true then return end
  if type(kind) == "string" and kind:sub(1, 13) == "conversation." then
    local canonical = kind == conversation_protocol.fact_recorded.kind
      and (decoded.body.duplicate ~= true or decoded.body.image_acceptance ~= nil)
    if not canonical then return end
  end
  return true
end

local function replay_step(row, session_id, json_null)
  if type(row) ~= "table" or row.origin ~= "step" or type(row.payload) ~= "string" then return end
  local saved = event.decode(row)
  local target = row.target
  if target == json_null then target = nil end
  if saved and target == nil and not row.historical
      and replay.event_control(saved.decoded) == session_protocol.session_start.kind
      and saved.body.session_id == session_id then
    return "producer", saved.body.producer_id
  elseif reconstructive_payload(saved) then
    if target == nil or (type(target) == "string" and not (images.is_image_append(saved.body)
        or images.is_action_image(saved.body) or images.is_action_request(saved.body))) then
      return "send", target
    end
    return "retained"
  end
end

local BOOT_PREFIX_LIMIT = 4096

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
  local validate_resume = options.validate_resume
  local replay_receipts = options.replay_receipts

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

    -- Only imports of already-written rows occupy these synchronous chunks.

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

  -- The live prefix for the generation's first opening, once. An opening
  -- after an overflowed prefix reports persistence failure and writes nothing.
  local function take_boot_prefix()
    local prefix = state.boot_pending or {}
    state.boot_pending = nil
    if state.boot_overflowed then
      state.boot_overflowed = nil
      persistence_failed(("More than %d bus rows arrived before the session opened; "
        .. "the session file would not hold the whole log"):format(BOOT_PREFIX_LIMIT))
    end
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

  local function replay_start(session_id, request_id, resume_id, total, source_producer_id)
    return session_protocol.replay_start {
      session_id = session_id, request_id = request_id, resume_id = resume_id,
      count = total, source_producer_id = source_producer_id,
    }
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
    if not state.current_session_path and state.checked_pending then
      state.checked_pending[#state.checked_pending + 1] = entry
      return
    end
    if not state.current_session_path and state.boot_pending then
      if #state.boot_pending >= BOOT_PREFIX_LIMIT then
        -- The journal must be the log. The first opening fails loudly instead
        -- of starting mid-stream (see take_boot_prefix).
        state.boot_pending, state.boot_overflowed = nil, true
      else
        state.boot_pending[#state.boot_pending + 1] = entry
      end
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
    if state.receipt_plan then
      replay_receipts.abort(state.receipt_plan)
      state.receipt_plan = nil
    end
    if state.replay_file then
      state.replay_file:close()
      state.replay_file = nil
    end
    state.replay_session_id = nil
    state.checked_pending = nil
    state.replay_generation = state.replay_generation + 1
  end

  local function replay_chunks(fh, total, session_id, report_progress, snapshot, fail, read_row)
    local row_index = 0
    local function cursor()
      if snapshot then return snapshot.offsets[row_index] end
      local offset, err = fh:seek()
      if offset == nil then fail("reader seek failed: " .. tostring(err)) end
      return offset
    end

    local progress_step = math.max(1, math.ceil(total / MAX_PROGRESS_UPDATES))
    local next_progress = progress_step
    local source_producer_id

    return function()
      local chunk_start = cursor()
      if chunk_start == nil then return end
      local replay_entries = {}
      local chunk_producer_id = source_producer_id
      local scanned = 0
      while #replay_entries < REPLAY_CHUNK_ENTRIES do
        local offset = cursor()
        if offset == nil then return end
        if offset >= total then break end

        local payload, kind, value
        if snapshot then
          row_index = row_index + 1
          local operation = snapshot.operations[row_index]
          kind, value, payload = operation.kind, operation.value, operation.payload
        else
          local decoded
          if read_row then
            local ok, row = pcall(read_row)
            if not ok then fail(row); return end
            decoded = row
          else
            local line, read_error = fh:read("*l")
            if line == nil then
              fail(read_error and ("reader failed: " .. tostring(read_error))
                or "unexpected EOF before sampled session size")
              return
            end
            if line:sub(1, 12) ~= [[{"_session":]] then
              local ok, row = pcall(json.decode, line)
              if ok then decoded = row end
            end
          end
          kind, value = replay_step(decoded, session_id)
          if kind == "send" then payload = decoded.payload end
        end
        local after = cursor()
        if after == nil then return end
        if after <= offset or after > total then
          fail("session file changed or reader made no progress")
          return
        end

        if kind == "producer" then
          -- The original start is evidence, not a control to republish.
          -- If this chunk already has rows, the next chunk uses the new ID.
          source_producer_id = value
          if source_producer_id ~= chunk_producer_id and #replay_entries > 0 then break end
          chunk_producer_id = source_producer_id
        elseif kind == "send" then
          replay_entries[#replay_entries + 1] = { payload = payload, target = value, line = snapshot and row_index + 1 }
        end
        scanned = scanned + 1
        if after - chunk_start >= REPLAY_CHUNK_BYTES or (read_row and scanned >= REPLAY_CHUNK_ENTRIES) then break end
      end

      local replayed = cursor()
      if replayed == nil then return end
      local complete = replayed >= total
      local progress_due = report_progress and replayed >= next_progress and not complete
      if progress_due then next_progress = replayed + progress_step end
      return replay_entries, chunk_producer_id, complete, progress_due and replayed or nil, row_index
    end
  end

  local function chunk_frames(entries, source, progress, session_id, request_id, resume_id, total, control, emit)
    control(replay_start(session_id, request_id, resume_id, total, source))
    for _, entry in ipairs(entries) do emit(entry.payload, entry.target, entry.line) end
    control(session_protocol.replay_end {
      session_id = session_id, request_id = request_id, resume_id = resume_id,
    })
    if progress then
      control(session_protocol.replay_progress {
        session_id = session_id, request_id = request_id, resume_id = resume_id,
        replayed = progress, total = total,
      })
    end
  end

  -- Strict and legacy replay use the same chunk cursor. Only strict replay
  -- materializes a finite sequence of wire strings before acquiring the writer.
  local function publish_prepared(plan, frame)
    if plan.receipts then
      local ok, failure = replay_receipts.publish(plan, frame)
      if not ok then
        plan.fail(nefor.json.decode(frame.payload).body.kind, failure, frame.line)
        return false
      end
    else
      nefor.engine.send(frame.payload, frame.target)
    end
    return true
  end

  local function begin_replay(fh, total, session_id, request_id, resume_id, report_progress, generation, finish, plan, next_chunk)
    state.replay_session_id = session_id
    state.replay_file = fh
    local function fail(message)
      cancel_replay()
      transition_failed("resume", request_id, session_id,
        "Session reconstruction is incomplete: " .. tostring(message), resume_id)
    end
    if not plan and not next_chunk then
      next_chunk = replay_chunks(fh, total, session_id, report_progress, nil, fail)
    end
    local index, delivered = 0, 0
    local function step()
      if generation ~= state.replay_generation then return end
      local complete
      if plan then
        index = index + 1
        for _, frame in ipairs(plan.chunks[index]) do
          if not publish_prepared(plan, frame) then return end
        end
        complete = index == #plan.chunks
        delivered = plan.delivered
      else
        local entries, source, last, progress = next_chunk()
        if not entries then return end
        chunk_frames(entries, source, progress, session_id, request_id, resume_id, total,
          send_control, nefor.engine.send)
        complete = last
        delivered = delivered + #entries
      end
      if complete then
        if fh then fh:close() end
        state.replay_file = nil
        if plan and plan.receipts then
          -- The broker folds this chunk before the next continuation. Do
          -- not announce success ahead of fallible manager projection appends.
          nefor.engine.defer(function()
            if generation == state.replay_generation then finish(delivered) end
          end)
        else
          finish(delivered)
        end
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

  local function check_wire(index, description, payload, target)
    local called, admitted, failure = pcall(nefor.engine.check_frame, payload, target)
    if not called or not admitted then
      local reason = called and failure.message or tostring(admitted)
      error(("%s rejected at session line %d: %s"):format(description, index, reason), 0)
    end
  end

  local function decode_jsonl_row(line, index)
    if line:sub(-1) ~= "\n" then error("unterminated session JSONL line " .. index, 0) end
    local decoded, row = pcall(json.decode, line)
    if not decoded then error("invalid JSON at session line " .. index, 0) end
    return row
  end

  local function read_import(reader, total, target_session_id, validate_import, cooperative, verify_append)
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
      local null = json.decode("null")
      local rows, offsets = {}, { [0] = assert(reader:seek()) }
      local operations = cooperative and {}
      while offsets[#rows] < total do
        local index = #rows + 1
        local row = read_row(index + 1)
        local valid, err = pcall(nefor.engine.check_log_entry, row)
        if not valid then error(("invalid session row at line %d: %s"):format(index + 1, err), 0) end
        local kind, value = replay_step(row, target_session_id, null)
        if kind then
          check_wire(index + 1, "saved step frame", row.payload, kind == "send" and value or nil)
        end
        if operations then
          operations[index] = { kind = kind, value = value, line = index + 1,
            payload = kind == "send" and row.payload or nil }
        end
        rows[index], offsets[index] = row, assert(reader:seek())
      end
      assert(offsets[#rows] == total, "session file changed during import")
      validate_import(rows, null)
      return { rows = rows, offsets = offsets, operations = operations, journal = journal }
    end)
    if not ok then return nil, "Session import failed: " .. tostring(snapshot) end
    return snapshot
  end

  local function prepare_replay(snapshot, total, id, request_id, resume_id, show_loading, writer_opening_id)
    local plan = { chunks = {}, delivered = 0 }
    local function wire(index, body, writer_id)
      local payload = encode_control(control_envelope(body), writer_id)
      check_wire(index, body.kind .. " frame", payload)
      return { payload = payload, line = index }
    end
    plan.start = wire(1, session_protocol.session_start {
      session_id = id, request_id = request_id, resume_id = resume_id, from_resume = true,
    }, writer_opening_id)
    if show_loading then
      plan.loading = wire(1, session_protocol.resume_loading {
        session_id = id, request_id = request_id, resume_id = resume_id,
      })
    end
    local next_chunk = replay_chunks(nil, total, id, show_loading, snapshot, function(message) error(message, 0) end)
    local line = 1
    repeat
      local entries, source, complete, progress, row_index = next_chunk()
      local chunk = {}
      local function emit(payload, target, saved_line)
        chunk[#chunk + 1] = { payload = payload, target = target, line = saved_line }
      end
      chunk_frames(entries, source, progress, id, request_id, resume_id, total,
        function(body) chunk[#chunk + 1] = wire(line, body) end, emit)
      plan.chunks[#plan.chunks + 1] = chunk
      plan.delivered = plan.delivered + #entries
      line = row_index + 1
    until complete
    plan.done = wire(line, session_protocol.resume_ended {
      session_id = id, request_id = request_id, resume_id = resume_id, replayed = plan.delivered,
    })
    if replay_receipts then
      plan.receipts = replay_receipts.prepare(plan, function(frame, description, payload, target)
        check_wire(frame.line, description, payload, target)
      end)
    end
    return plan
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
    -- Cooperative cold readers can now use the same progress frames. Seeded
    -- private import returns before publishing any cooperative replay.
    local requested_resume_id = resume_id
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
    local snapshot, import_start, import_done, plan
    local writer_opening_id = identify_opening and uuid_v4() or nil
    if validate_import or validate_resume then
      local import_error
      resume_id = resume_id or uuid_v4()
      local validate = validate_import or validate_resume
      if validate_import then
        validate = function(rows, null)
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
          if prepare_import then prepare_import(rows, opening, done, null) end
        end
      end
      snapshot, import_error = read_import(reader, total, target_session_id, validate, not validate_import, true)
      if snapshot and not validate_import then
        local ok, prepared = pcall(prepare_replay, snapshot, total, target_session_id, request_id, resume_id,
          true, writer_opening_id)
        if ok then plan = prepared
        else snapshot, import_error = nil, "Session import failed: " .. tostring(prepared) end
      end
      reader:close()
      reader = nil
      if not snapshot then
        reject(import_error)
        return nil
      end
    end
    local fh, err, had_content
    if snapshot then
      fh, err = nefor.fs.open_verified_append(acquired.path, snapshot.journal)
      snapshot.journal = nil
      had_content = true
    else
      fh, err, had_content = open_session_file(acquired.path, target_session_id)
    end
    if not fh then
      if reader then reader:close() end
      if nefor.log then nefor.log.error("sessions.resume: failed to open session file", {
        path = acquired.path, error = err,
      }) end
      reject(tostring(err))
      return nil
    end
    if validate_import then
      local ok, seed_error = pcall(nefor.engine.seed_log, snapshot.rows)
      if not ok then
        fh:close()
        reject("Session import failed: " .. tostring(seed_error))
        return nil
      end
    end
    local function activate_writer()
      state.current_session_id = target_session_id
      state.current_session_path = acquired.path
      state.writer_opening_id = writer_opening_id
      state.current_session_file = fh
      state.should_prune_session = not had_content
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
    end
    if validate_import then
      local function activate()
        activate_writer()
        nefor.engine.send(import_start)
        nefor.engine.send(import_done)
      end
      if defer_activation then
        -- The broker accepts seed only at boot, but the writer and opening
        -- facts need not become live until composition prerequisites settle.
        defer_activation(activate, function() fh:close() end)
      else
        activate()
      end
      return target_session_id
    end
    activate_writer()
    resume_id = resume_id or uuid_v4()
    if plan then
      if plan.receipts then
        state.receipt_plan = plan
        plan.fail = function(stage, failure, line)
          if state.receipt_plan ~= plan then return end
          local started = plan.opening_index ~= nil
          cancel_replay()
          -- Already appended occurrences are real history. Stop writing to
          -- this journal, but keep the started identity for orderly shutdown.
          close_session_file()
          state.current_session_path, state.writer_opening_id = nil, nil
          if not started then state.current_session_id = nil end
          local message = ("Session reconstruction is incomplete: %s%s rejected%s. Restart nefor to recover.")
            :format(stage, line and (" at session line " .. line) or "",
              failure and (": " .. (type(failure) == "table" and (failure.code .. ": " .. failure.message)
                or tostring(failure))) or "")
          local body = session_protocol.transition_failed {
            operation = "resume", request_id = request_id, session_id = target_session_id,
            message = message, resume_id = started and resume_id or requested_resume_id,
            before_activation = not started or nil,
          }
          local ok, report_failure = nefor.engine.try_send(encode_control(control_envelope(body)))
          if not ok then
            -- Without a failure notification peers cannot safely leave their
            -- partial cursors. Do not keep running on an unretired opening.
            if nefor.log then nefor.log.error(message, { report_failure = report_failure }) end
            nefor.engine.shutdown()
          end
        end
      end
      if not publish_prepared(plan, plan.start) or (plan.loading and not publish_prepared(plan, plan.loading)) then
        return nil
      end
      local generation = state.replay_generation
      begin_replay(nil, total, target_session_id, request_id, resume_id, true, generation, function()
        if plan.receipts and not replay_receipts.complete(plan) then
          plan.fail("unmatched manager replay projection")
          return
        end
        if not publish_prepared(plan, plan.done) then return end
        state.replay_session_id = nil
        state.receipt_plan = nil
      end, plan)
      return target_session_id
    end
    send_control(session_protocol.session_start {
      session_id = target_session_id, from_resume = true, request_id = request_id, resume_id = resume_id,
    })
    send_control(session_protocol.resume_loading { session_id = target_session_id, request_id = request_id, resume_id = resume_id })
    local generation = state.replay_generation
    begin_replay(reader, total, target_session_id, request_id, resume_id, true, generation, function(replayed)
      if generation ~= state.replay_generation then return end
      state.replay_session_id = nil
      send_control(session_protocol.resume_ended {
        session_id = target_session_id, request_id = request_id,
        replayed = replayed, resume_id = resume_id,
      })
    end)
    return target_session_id
  end

  local function do_shutdown()
    state.shutting_down = true
    cancel_replay()
    -- Under private finalization the end row was already offered at cutoff;
    -- ingress is closed by the time this notification runs.
    if state.current_session_id and not finalize_session then
      send_control(session_protocol.session_end { session_id = state.current_session_id })
    end
    -- The broker still drains the canonical tail, including session_end,
    -- after this private lifecycle callback. The writer flushes each append.
    if state.should_prune_session then close_and_prune_if_empty() end
  end

  -- CLI admission stages only the existing reconstruction projection, not
  -- the journal or decoded payloads. No replay frame is visible until the
  -- complete scan and byte verification have succeeded.
  local function open_checked(id, request_id, resume_id, activate)
    if not valid_opening_ids("resume", id, request_id, resume_id) then
      state.initialised = false
      return
    end
    resume_id = resume_id or uuid_v4()
    local function reject(message)
      cancel_replay()
      state.initialised = false
      transition_failed("resume", request_id, id, "Session import failed: " .. tostring(message), resume_id, true)
    end
    if not valid_session_id(id) then return reject(string.format("invalid session id %q", tostring(id))) end
    local path = session_path_for(id)
    -- A missing session is an acquisition error, reported as on the unchecked path.
    if not session_file_exists(path) then
      cancel_replay()
      state.initialised = false
      return transition_failed("resume", request_id, id,
        string.format("session '%s' does not exist", id), resume_id, true)
    end
    local scan, total, err = nefor.fs.open_append_scan(path)
    if not scan then return reject(err) end
    state.replay_file = scan
    -- Boot traffic that arrives during the scan belongs to this opening, as
    -- it would with an unchecked writer opened at boot. A rejected scan
    -- discards it with the opening.
    state.checked_pending = take_boot_prefix()
    local generation = state.replay_generation
    local offset, line_number = 0, 0
    local function read_row()
      local line, read_error = scan:read_line()
      line_number = line_number + 1
      if not line then error(read_error or ("cannot read session JSONL line " .. line_number), 0) end
      offset = offset + #line
      local row = decode_jsonl_row(line, line_number)
      if line_number == 1 and type(row) == "table" and row._session == true then
        if row.session_id ~= id then error("invalid session header", 0) end
        return nil
      end
      -- Legacy headerless journals still project their first row.
      return row
    end
    if total == 0 then return reject("cannot read session JSONL line 1") end
    local next_chunk = replay_chunks({ seek = function() return offset end }, total, id, true, nil, reject, read_row)
    local chunks = {}
    local index = 0
    local function staged_chunk()
      index = index + 1
      local chunk = chunks[index]
      chunks[index] = nil
      return chunk.entries, chunk.source, chunk.complete, chunk.progress
    end
    local function verify()
      if generation ~= state.replay_generation then return end
      local done, writer, failure = scan:verify_append()
      if done == nil then return reject(failure) end
      if not done then return nefor.engine.defer(verify) end
      scan:close()
      state.replay_file = nil
      state.current_session_id = id
      state.current_session_path = path
      state.current_session_file = writer
      state.writer_opening_id = identify_opening and uuid_v4() or nil
      state.should_prune_session = false
      local early = state.checked_pending or {}
      state.checked_pending = nil
      if #early > 0 then
        local written, write_error = write_rows(writer, early)
        if written then
          observe_flushed_rows(early, id, state.writer_opening_id)
        else
          persistence_failed(write_error)
        end
      end
      send_control(session_protocol.session_start {
        session_id = id, from_resume = true, request_id = request_id, resume_id = resume_id,
      })
      send_control(session_protocol.resume_loading { session_id = id, request_id = request_id, resume_id = resume_id })
      begin_replay(nil, total, id, request_id, resume_id, true, generation, function(replayed)
        state.replay_session_id = nil
        send_control(session_protocol.resume_ended {
          session_id = id, request_id = request_id, replayed = replayed, resume_id = resume_id,
        })
      end, nil, staged_chunk)
      activate(id)
    end
    local function step()
      if generation ~= state.replay_generation then return end
      local entries, source, complete, progress = next_chunk()
      if not entries then return end
      if #entries > 0 or progress or complete then
        chunks[#chunks + 1] = { entries = entries, source = source, complete = complete, progress = progress }
      end
      nefor.engine.defer(complete and verify or step)
    end
    nefor.engine.defer(step)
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
    if not resuming and not valid_opening_ids("new", nil, request_id, resume_id) then return nil end
    state.initialised = true

    if resuming then
      local resumed = open_saved(target_session_id, request_id, resume_id, validate_import, prepare_import, defer_activation)
      if not resumed then state.initialised = false end
      return resumed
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

  local history = replay.reader()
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
          and not persistence_error and not state.replay_session_id and not state.receipt_plan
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
        if state.replay_session_id or state.receipt_plan then
          unconfirmed("the session was still being resumed at cutoff")
        end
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
    local saved = event.decode(entry)
    local kind = saved and saved.kind
    local historical, frame = history(entry, saved and saved.decoded)
    if not historical or frame == "start" then persist_envelope(entry, kind) end
    if index == ordinary_through + 1 then ordinary_through = index end
    if historical then return end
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
    init_checked     = function(id, request_id, resume_id, activate)
      if state.initialised or state.shutting_down then return end
      state.initialised = true
      open_checked(id, request_id, resume_id, activate)
    end,
    check_import     = check_import,
    init_import      = function(id, request_id, resume_id, validate_import, prepare_import, defer_activation)
      assert(type(validate_import) == "function", "init_import requires a session import validator")
      return do_init(id, request_id, resume_id, validate_import, prepare_import, defer_activation)
    end,
    ready            = function() return state.initialised and state.current_session_path ~= nil and state.replay_session_id == nil end,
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
        cancel_replay()
      end,
    }
  end
  return actor
end

-- A config can allocate the opening identity before initializing its actors.
return { new = new, new_resume_id = uuid_v4 }
