-- Messages on the bus, and the ids in them.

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

-- Puts on the bus that `from` says this body. With a target, it is meant for that actor.
-- Returns true, or nil and why the body isn't JSON, such as a text that isn't UTF-8.
function M.checked_emit_as(from, target, body)
  local payload, err = json.encode {
    type = "event",
    from = from,
    ts   = nefor.engine.now(),
    body = body,
  }
  if not payload then return nil, err end
  nefor.engine.send(payload, target)
  return true
end

-- The same for a body that is always JSON. If one isn't, the person hears of it.
function M.emit_as(from, target, body)
  local sent, err = M.checked_emit_as(from, target, body)
  if sent then return end
  nefor.log.error("envelope: a message could not be encoded", { from = from, kind = body.kind, error = err })
  M.emit_as("core.envelope", nil, chat_protocol.popup {
    level = "error",
    text  = "internal error: failed to encode bus event (kind=" .. tostring(body.kind) .. "); see engine log",
  })
end

return M
