-- Envelope construction and shared ID allocation.

local chat_protocol = require("nefor.chat_protocol")
local M = {}

local json = nefor.json

-- Ids must differ within the whole process, so everyone counts together.
-- ast-grep-ignore: changing-file-variable
local id_seq = 0

function M.next_seq()
  id_seq = id_seq + 1
  return id_seq
end

-- These ids start over whenever a session is opened, so a saved one can come back. They
-- have a counter of their own: with the one above, how many uuids were made before would
-- decide whether that happens, and the tests that open a session twice couldn't count on it.
-- ast-grep-ignore: changing-file-variable
local last_id = 0

-- An id for something that ends with this process. What must differ from everything saved
-- takes uuid_lite.
function M.next_id(prefix)
  last_id = last_id + 1
  return prefix .. "-" .. last_id
end

-- Use the VM’s random seed so processes started in the same second do not share an ID sequence.
function M.uuid_lite()
  return string.format(
    "rg-%d-%d-%d",
    os.time(),
    M.next_seq(),
    math.random(0, 2 ^ 31 - 1)
  )
end

-- Stamp outbound envelopes here; the engine carries their payloads without
-- interpreting them. A nil target broadcasts; a peer name requests delivery
-- to that peer.
local function emit_as(from, target, body, checked)
  local payload, encode_err = json.encode {
    type = "event",
    from = from,
    ts   = nefor.engine.now(),
    body = body,
  }
  if not payload then
    -- Checked callers own invocation cleanup and a small semantic fallback.
    if checked then return nil, encode_err, "encoding" end
    local kind = (type(body) == "table" and tostring(body.kind)) or "(unknown)"
    nefor.log.error("agentic_workflow: json.encode failed — payload not emitted", {
      kind  = kind,
      error = encode_err,
    })
    local popup = json.encode {
      type = "event",
      from = "core.envelope",
      ts   = nefor.engine.now(),
      body = chat_protocol.popup {
        level = "error",
        text  = "internal error: failed to encode bus event (kind="
                .. kind .. "); see engine log",
      },
    }
    if popup and nefor.engine and nefor.engine.send then
      pcall(nefor.engine.send, popup)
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

return M
