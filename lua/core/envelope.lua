-- Envelope construction + id helpers.
--
-- Envelopes are stamped with from="engine" + ts via nefor.engine.now() and
-- shipped via nefor.engine.send. A pcall around json.encode catches
-- non-UTF-8 payloads, surfaces a chat.popup, and exits the engine cleanly
-- so a broker hang doesn't strand the user.
--
-- `id_seq` lives here because both `uuid_lite()` (this module) and
-- `ids.mint_chat_run_id()` fold the same monotonic counter into their
-- output for collision resistance. ids.lua reads/bumps it via
-- `next_seq()`.

local chat_protocol = require("nefor.chat_protocol")
local M = {}

local json = nefor.json

-- Seed math.random at module load so uuid_lite / mint_chat_run_id
-- don't draw from the deterministic Lua-default sequence. os.time() is
-- whole-seconds; mix in os.clock() (sub-second CPU time) and the
-- address of a fresh table for additional entropy across processes
-- spawned in the same wall-clock second.
do
  local addr_byte = string.byte(tostring({}):sub(-2, -2)) or 0
  math.randomseed((os.time() * 1000) + math.floor((os.clock() or 0) * 1e6) + addr_byte)
end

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

function M.uuid_lite()
  id_seq = id_seq + 1
  return string.format(
    "rg-%d-%d-%d",
    os.time(),
    id_seq,
    math.random(0, 2 ^ 31 - 1)
  )
end

-- Build an envelope and ship it via the engine's send binding. NCP §3
-- requires `from`+`ts` on every wire envelope; the engine forwards our
-- payloads verbatim, so we stamp them ourselves. Target nil = broadcast
-- (engine fans out); a string targets one peer.
--
-- json.encode is wrapped in pcall: a payload that contains non-UTF-8
-- bytes (e.g. binary file content reaching the bus, or a UTF-8-truncated
-- multibyte boundary from a buggy producer) would otherwise raise from
-- the bus dispatcher with no path back to the run — engine logs the
-- error but the broker keeps idling, hanging the user. On encode
-- failure: emit a synthesised chat.popup so the user sees something
-- failed, log loudly, and request engine exit so the run terminates
-- cleanly instead of hanging.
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
    if nefor.engine and type(nefor.engine.shutdown) == "function" then
      nefor.engine.shutdown { code = 1, reason = "composition requested shutdown", grace_ms = 2000 }
    end
    return
  end
  -- target ~= nil → engine sends to one peer (one log entry).
  -- target == nil → engine broadcasts to every ready peer (still ONE log
  -- entry, with target=None on the broker side). Ship one entry; the
  -- broker's targeted/broadcast distinction handles peer fan-out without
  -- the actor.lua bus subscriber dispatching the same envelope N times.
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

-- Admission is checked before publication by the engine. Checked callers own
-- encoding rejection as well: nil, error, "encoding" distinguishes it from a
-- typed engine admission error. Unchecked emission retains fail-fast encoding.
function M.checked_emit_as(from, target, body)
  return emit_as(from, target, body, true)
end

function M.checked_emit(target, body)
  return M.checked_emit_as("engine", target, body)
end

-- Test-only: reset module-level counters.
function M._reset()
  id_seq = 0
  id_counter = 0
end

return M
