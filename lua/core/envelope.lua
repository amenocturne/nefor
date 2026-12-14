-- Envelope construction and shared ID allocation.

local chat_protocol = require("nefor.chat_protocol")
local M = {}

local json = nefor.json

local id_seq = 0
local id_counter = 0

function M.next_seq()
  id_seq = id_seq + 1
  return id_seq
end

function M.next_id(prefix)
  id_counter = id_counter + 1
  return prefix .. "-" .. tostring(id_counter)
end

function M.advance_id_past(id_string)
  local n = tonumber(id_string:match("%-(%d+)$"))
  if n and n >= id_counter then
    id_counter = n
  end
end

-- Use the VM’s random seed so processes started in the same second do not share an ID sequence.
function M.uuid_lite()
  id_seq = id_seq + 1
  return string.format(
    "rg-%d-%d-%d",
    os.time(),
    id_seq,
    math.random(0, 2 ^ 31 - 1)
  )
end

-- Stamp outbound envelopes here; the engine carries their payloads without
-- interpreting them. A nil target broadcasts; a peer name requests delivery
-- to that peer.
function M.emit(target, body)
  return M.emit_as("engine", target, body)
end

-- Emit with a custom `from` identity. Used by contract libs that emit
-- on behalf of a canonical-type plugin (e.g. `generic-provider`,
-- `generic-tool`) — combinators reads `envelope.from` to namespace
-- declared types, so Lua-resident type registrations have to set the
-- field to the canonical-plugin name, not the engine.
local function emit_as(from, target, body, checked)
  local ok, payload = pcall(json.encode, {
    type = "event",
    from = from,
    ts   = nefor.engine.now(),
    body = body,
  })
  if not ok then
    -- Checked callers own invocation cleanup and a small semantic fallback.
    if checked then return nil, payload, "encoding" end
    local kind = (type(body) == "table" and tostring(body.kind)) or "(unknown)"
    nefor.log.error("agentic_workflow: json.encode failed — payload not emitted", {
      kind  = kind,
      error = tostring(payload),
    })
    local popup_ok, popup_payload = pcall(json.encode, {
      type = "event",
      from = "engine",
      ts   = nefor.engine.now(),
      body = chat_protocol.popup {
        level = "error",
        text  = "internal error: failed to encode bus event (kind="
                .. kind .. "); see engine log",
      },
    })
    if popup_ok and nefor.engine and nefor.engine.send then
      for _, peer in ipairs(nefor.engine.plugins()) do
        pcall(nefor.engine.send, popup_payload, peer)
      end
    end
    return
  end
  -- Publish once so the composition can fan out the event without duplicating its log row.
  if checked then
    local sent, err = pcall(nefor.engine.send, payload, target)
    if not sent then return nil, err end
  else
    nefor.engine.send(payload, target)
  end
  return true
end

function M.emit_as(from, target, body)
  return emit_as(from, target, body, false)
end

-- A third return value of "encoding" separates JSON errors from executor admission errors.
function M.checked_emit_as(from, target, body)
  return emit_as(from, target, body, true)
end

function M.checked_emit(target, body)
  return M.checked_emit_as("engine", target, body)
end

function M._reset()
  id_seq = 0
  id_counter = 0
end

return M
