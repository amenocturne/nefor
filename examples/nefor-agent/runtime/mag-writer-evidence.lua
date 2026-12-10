-- Evidence that lets MAG skip writing a duplicate tool-feedback snapshot.
--
-- MAG saves a snapshot of a tool's feedback with the conversation. When the
-- session writer has already flushed that feedback, the snapshot would only
-- repeat it. So the session writer reports each flushed tool row here, MAG
-- names the rows it is about to rely on when it asks for a conversation's
-- context, and the context snapshot MAG receives back carries the receipts
-- for those rows. MAG defers the snapshot only for rows it has a receipt for;
-- without one it writes the snapshot as before, so missing evidence costs a
-- duplicate, never a loss.
--
--   session writer --flushed row--> receipts
--   MAG --context request + row ids--> reads
--   conversation-manager --context snapshot--> + matching receipts --> MAG
--
-- Both tables are small rings, not history: an old entry is dropped when a
-- new one needs its slot. The evidence also never costs an extra frame: it
-- rides on a frame that is sent anyway, and is left out when it would not fit.
local session_protocol = require("nefor.session_protocol")

local M = {}

local writer_opened_kind = "conversation.feedback_writer.opened"
local writer_flushed_kind = "conversation.feedback_writer.flushed"

-- enabled: whether MAG may defer at all; when false, the evidence fields are
-- only stripped. bounds: { max_id_bytes, max_ids_per_read, remembered_reads,
-- remembered_receipts } (config/limits.lua).
function M.new(enabled, bounds)
  local max_id = bounds.max_id_bytes
  local receipt_opening, receipt_cursor = nil, 1
  local receipts, receipt_ring = {}, {}
  local reads, read_ring, read_cursor = {}, {}, 1

  local function bounded_id(value)
    return type(value) == "string" and #value <= max_id
  end

  local function observe_flushed_row(receipt)
    if not bounded_id(receipt.event_id) or not bounded_id(receipt.conversation_id) then return end
    if receipt.opening_id ~= receipt_opening then
      receipt_opening, receipt_cursor = receipt.opening_id, 1
      receipts, receipt_ring = {}, {}
    end
    local previous = receipt_ring[receipt_cursor]
    if previous and receipts[previous.event_id] == previous then
      receipts[previous.event_id] = nil
    end
    receipt_ring[receipt_cursor] = receipt
    receipt_cursor = receipt_cursor % bounds.remembered_receipts + 1
    receipts[receipt.event_id] = receipt
  end

  local function remember_read(env, opening_id, session_id)
    local b = env.body
    if not enabled or env.from ~= "mag" or not opening_id or not session_id
        or not bounded_id(b.request_id) or not bounded_id(b.conversation_id)
        or type(b.writer_event_ids) ~= "table" or #b.writer_event_ids == 0
        or #b.writer_event_ids > bounds.max_ids_per_read then return end
    local ids = {}
    for _, id in ipairs(b.writer_event_ids) do
      if type(id) ~= "string" or id == "" or #id > max_id then return end
      ids[#ids + 1] = id
    end
    local previous = read_ring[read_cursor]
    if previous and reads[previous.request_id] == previous then reads[previous.request_id] = nil end
    local read = { request_id = b.request_id, conversation_id = b.conversation_id,
      opening_id = opening_id, session_id = session_id, ids = ids }
    read_ring[read_cursor], reads[b.request_id] = read, read
    read_cursor = read_cursor % bounds.remembered_reads + 1
  end

  -- The receipts a context snapshot answers, or nil.
  local function evidence_for(env, writer_opening)
    local body = env.body
    local read = reads[body.request_id]
    if not read or read.conversation_id ~= body.conversation_id then return nil end
    reads[body.request_id] = nil
    if body.found ~= true or read.opening_id ~= writer_opening() then return nil end
    local batch = nefor.json.mark_array({})
    for _, id in ipairs(read.ids) do
      local item = receipts[id]
      if item and item.conversation_id == read.conversation_id and item.session_id == read.session_id
          and item.opening_id == read.opening_id then
        batch[#batch + 1] = { event_id = id, sequence = item.sequence,
          session_id = item.session_id, opening_id = item.opening_id }
      end
    end
    if #batch > 0 then return batch end
  end

  -- The envelope MAG receives: the session start names the writer's opening,
  -- a context snapshot carries its receipts, and neither field is passed on
  -- from anywhere else.
  local function patch(env, writer_opening)
    local body = env.body
    local opening_id, evidence
    if enabled then
      if env.session_control == session_protocol.session_start.kind and body.kind == session_protocol.session_start.kind then
        opening_id = body.writer_opening_id
      elseif env.original_broadcast_step and env.from == "conversation-manager"
          and body.kind == "conversation.context.snapshot" and type(body.conversation_id) == "string" then
        evidence = evidence_for(env, writer_opening)
      end
    end
    if opening_id == body.writer_opening_id and evidence == nil and body.writer_flush_receipts == nil then return env end
    local copy, nested = {}, {}
    for key, value in pairs(env) do copy[key] = value end
    for key, value in pairs(body) do
      if key ~= "writer_opening_id" and key ~= "writer_flush_receipts" then nested[key] = value end
    end
    copy.body = nested
    nested.writer_opening_id = opening_id
    if evidence then
      nested.writer_flush_receipts = evidence
      local ok, fits = pcall(function()
        return nefor.engine.check_frame(nefor.json.encode({ type = copy.type, from = copy.from, ts = copy.ts, body = nested }))
      end)
      nested.writer_flush_receipts = ok and fits and evidence or nil
      if nested.writer_flush_receipts then
        for _, item in ipairs(evidence) do receipts[item.event_id] = nil end
      end
    end
    return copy
  end

  -- Wrap the MAG actor's raw traffic: take the row ids off its context
  -- requests, and patch what it receives. Call this before any other wrapper
  -- of the same functions, so this one sits next to the process.
  local function wrap(mag, sessions)
    local publish = mag.from_plugin
    mag.from_plugin = function(envs)
      for _, env in ipairs(envs) do
        if env.body.kind == "conversation.context.request" and env.body.writer_event_ids ~= nil then
          remember_read(env, sessions.writer_opening(), sessions.current_id())
          local forwarded, request = {}, {}
          for key, value in pairs(env) do forwarded[key] = value end
          for key, value in pairs(env.body) do if key ~= "writer_event_ids" then request[key] = value end end
          forwarded.body = request
          env = forwarded
        end
        publish({ env })
      end
    end
    local deliver = mag.to_plugin
    mag.to_plugin = function(envs)
      local inputs = {}
      for _, env in ipairs(envs) do
        if env.body.kind ~= writer_opened_kind and env.body.kind ~= writer_flushed_kind then
          inputs[#inputs + 1] = patch(env, sessions.writer_opening)
        end
      end
      deliver(inputs)
    end
  end

  return {
    -- For the session writer; nil when deferral is off, so it reports nothing.
    observe_flushed_row = enabled and observe_flushed_row or nil,
    wrap = wrap,
  }
end

return M
