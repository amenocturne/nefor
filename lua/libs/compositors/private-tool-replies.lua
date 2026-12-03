-- Retain already-shaped tool results beside, not in, the ordered bus.
-- The example agent owns the native audience and passes its original Step payload
-- to take. Tokens and reservations are one-shot and not tool protocol data.
local tool = require("nefor.tool_protocol")
local M = { marker = tool.pending_result_kind }

function M.new(opts)
  local count, bytes, live, wire_open = 0, 0, true, true
  local reserved, pending = {}, {}
  local retire_source
  local cap, limit = opts.max_count or 128, opts.max_bytes or 4 * 1024 * 1024
  local source = assert(opts.source)

  local function encode(ts, body)
    local ok, wire = pcall(opts.encode, { type = "event", from = source, ts = ts, body = body })
    if ok and type(wire) == "string" and opts.check_frame(wire) then return wire end
  end

  local function release(slot)
    if reserved[slot] ~= true then return end
    reserved[slot], pending[slot.token] = nil, nil
    count, bytes = count - 1, bytes - slot.bytes
    slot.wire, slot.fallback, slot.marker = nil, nil, nil
  end

  local function reserve(id, name)
    if not live or count >= cap or type(id) ~= "string" or #id == 0 or #id > 512
        or name ~= "read_file" then return end
    local token, ts = opts.mint(), opts.now()
    if pending[token] then return end
    local fallback = encode(ts, { kind = "tool.result", id = id, name = name,
      error = "Capability response publication failed; prior effects are unknown", error_code = "output_rejected" })
    local marker = encode(ts, { kind = M.marker, token = token, id = id, failed = true })
    if not fallback or not marker or bytes + #fallback + #marker > limit then return end
    local slot = { id = id, name = name, token = token, ts = ts, fallback = fallback,
      marker = marker, bytes = #fallback + #marker }
    count, bytes = count + 1, bytes + slot.bytes
    reserved[slot], pending[token] = true, slot
    return slot
  end

  local function publish(slot, body)
    if not slot or not reserved[slot] or slot.wire then return false end
    if not wire_open then release(slot); return true end
    if body.kind ~= "tool.result" or body.id ~= slot.id or body.name ~= slot.name then release(slot); return false end
    local wire = encode(slot.ts, body)
    local marker = encode(slot.ts, { kind = M.marker, token = slot.token, id = slot.id,
      failed = tool.has_error(body) })
    if wire and marker and bytes - #slot.marker + #marker + #wire <= limit then
      local delta = #wire + #marker - #slot.marker
      bytes, slot.bytes, slot.marker = bytes + delta, slot.bytes + delta, marker
    else
      wire = slot.fallback
    end
    slot.wire = wire
    local sent, admitted = pcall(opts.try_send, slot.marker)
    if sent and admitted then return true end
    release(slot)
    return false
  end

  local function take(token, payload)
    if not wire_open or type(token) ~= "string" then return end
    local slot = pending[token]
    if not slot or not slot.wire or slot.marker ~= payload then return end
    local wire, fallback = slot.wire, slot.fallback
    release(slot)
    return wire, fallback
  end

  local function cancel(slot)
    if slot and not slot.wire then release(slot) end
  end

  local function disconnect()
    if not live then return end
    live, wire_open = false, false
    for slot in pairs(reserved) do release(slot) end
    if retire_source then retire_source() end
  end

  local function bind_source(retire)
    assert(type(retire) == "function" and retire_source == nil)
    retire_source = retire
    if not live then retire_source() end
  end

  return { reserve = reserve, publish = publish, take = take, cancel = cancel,
    disconnect = disconnect, bind_source = bind_source,
    close_wire = function() wire_open = false end, wire_open = function() return wire_open end }
end

-- Interleave private sends with the existing ordinary delivery path.
function M.mag_egress(opts)
  return function(envs)
    if not opts.transport.wire_open() then return end
    local inputs = {}
    local function close_egress(err)
      -- The broker reports failure on the ordered bus. Leave Lua custody
      -- untouched until that row, so earlier accepted work still folds.
      opts.transport.close_wire()
      -- Keep normal NCP failure reporting and stop the ordered batch; the
      -- private reply must not overtake an unattempted prefix member.
      error(err, 0)
    end
    local function flush_before_private()
      if #inputs == 0 then return end
      local ok, err = pcall(opts.ordinary, inputs)
      inputs = {}
      if not ok then close_egress(err) end
    end
    for _, env in ipairs(envs) do
      if env.body.kind == M.marker then
        flush_before_private()
        local wire, fallback = opts.transport.take(env.body.token, env.private_tool_marker_payload)
        if wire then
          local ok, err = pcall(opts.deliver, "mag", wire)
          if not ok then
            local kind = opts.error_kind(err)
            if (kind == "invalid_framing" or kind == "frame_too_large") and wire ~= fallback then
              ok, err = pcall(opts.deliver, "mag", fallback)
              if not ok then kind = opts.error_kind(err) end
            end
            if not ok then close_egress(err) end
          end
        end
      elseif env.from == "engine" and opts.mag_transport_lost(env.body) then
        flush_before_private()
        opts.transport.close_wire()
        return
      elseif not opts.not_for_mag[env.body.kind] then
        inputs[#inputs + 1] = env
      end
    end
    flush_before_private()
  end
end

return M
