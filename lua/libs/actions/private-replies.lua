-- One Lua-only binding per opted-in source. The raw Step request must be
-- exactly the frame registered here, not merely a matching caller or id.
local event = require("core.event")
local envelope = require("core.envelope")
local M = { marker = require("nefor.action_protocol").pending_result_kind }
local max_replies, max_reply_bytes, reserve = 128, 4 * 1024 * 1024, 1024
local max_queued, max_request_bytes = 1024, 8 * 1024 * 1024

local function frame(from, body)
  local ok, data = pcall(nefor.json.encode, { type = "event", from = from, ts = nefor.engine.now(), body = body })
  if ok and type(data) == "string" then return data end
end

local function append(payload)
  return pcall(nefor.engine.send, payload, nil)
end

function M.new(owner, requester)
  local requests, receipts, counts = {}, {}, { queued = 0, requests = 0, replies = 0, bytes = 0 }
  local binding = {}
  local function replace(slot, payload)
    local charge = math.max(reserve, #(payload or ""))
    if counts.bytes - slot.charge + charge > max_reply_bytes then return false end
    counts.bytes, slot.charge, slot.payload = counts.bytes - slot.charge + charge, charge, payload
    return true
  end
  local function release_request(slot)
    if slot.frame then
      counts.queued, counts.requests = counts.queued - 1, counts.requests - #slot.frame
      slot.frame = nil
    end
  end
  local function release_reply(slot)
    if slot.charge then
      counts.replies, counts.bytes = counts.replies - 1, counts.bytes - slot.charge
      slot.charge, slot.payload = nil, nil
    end
    if slot.token then receipts[slot.token] = nil end
  end
  local function remove(slot)
    requests[slot.id] = nil
    release_request(slot)
    release_reply(slot)
  end
  function binding.request(body, subscribed)
    if counts.queued >= max_queued or requests[body.id] or body.operation ~= "read_file" then return false end
    if subscribed and (counts.replies >= max_replies or counts.bytes + reserve > max_reply_bytes) then return false end
    local payload = frame(requester, body)
    if not payload or counts.requests + #payload > max_request_bytes then return false end
    local slot = { id = body.id, frame = payload }
    if subscribed then
      slot.charge = reserve
      counts.replies, counts.bytes = counts.replies + 1, counts.bytes + reserve
    end
    requests[slot.id] = slot
    counts.queued, counts.requests = counts.queued + 1, counts.requests + #payload
    if append(payload) then return true end
    remove(slot)
    return false
  end
  function binding.claim(raw, id)
    local slot = requests[id]
    if not slot or not slot.frame or raw.target ~= nil or slot.frame ~= raw.payload then return nil end
    release_request(slot)
    if not slot.charge then requests[id] = nil end
    return slot
  end
  function binding.detach(id)
    local slot = requests[id]
    if not slot then return end
    if slot.frame then release_reply(slot) else remove(slot) end
  end
  function binding.finish(slot, fields)
    if slot.frame or slot.token then return false end
    if not slot.charge then return true end
    if requests[slot.id] ~= slot then return false end
    local token = envelope.uuid_lite()
    local marker = frame(owner, { kind = M.marker, token = token })
    local payload = frame(owner, fields)
    if marker and payload and replace(slot, payload) then
      slot.token, slot.marker = token, marker
      receipts[token] = slot
      if append(marker) then return true end
      receipts[token], slot.token, slot.marker = nil, nil, nil
      replace(slot, nil)
    end
    return false
  end
  function binding.fail(slot)
    if requests[slot.id] == slot then remove(slot) end
  end
  function binding.take(raw, token)
    local slot = receipts[token]
    if not slot or raw.target ~= nil or raw.payload ~= slot.marker then return nil end
    local decoded = event.decode { payload = slot.payload }
    remove(slot)
    return decoded and decoded.body or nil
  end
  return binding
end

return M
