-- Each reader folds chunk provenance in bus order. The opening can
-- outlast a chunk: live traffic between chunks is not saved history.
local protocol = require("nefor.session_protocol")
local M = {}

local function text(value) return type(value) == "string" and value ~= "" end

function M.optional_id(value) return value == nil or text(value) end

local function start_shape(body)
  if body.from_resume == true and text(body.resume_id) then return "resume" end
  if (body.from_resume == nil or body.from_resume == false) and body.resume_id == nil then return "fresh" end
end

local function session_body(from, body)
  if from == "sessions" and type(body) == "table"
      and text(body.session_id) and text(body.producer_id) then return body end
end

-- NCP reserves exactly the controls that may change the cursor, before
-- plugin ingress can be republished as a step by a Lua wrapper.
function M.frame_control(from, body)
  if not session_body(from, body) then return end
  local kind = body.kind
  if kind == protocol.session_end.kind then return kind end
  if not M.optional_id(body.request_id) then return end
  if kind == protocol.session_start.kind then
    if start_shape(body) then return kind end
  elseif text(body.resume_id) and (kind == protocol.replay_start.kind or kind == protocol.replay_end.kind
      or kind == protocol.resume_ended.kind or kind == protocol.transition_failed.kind) then
    return kind
  end
end

local function broadcast_session_body(entry, envelope)
  if entry.origin == "step" and entry.target == nil and envelope and envelope.type == "event" then
    return session_body(envelope.from, envelope.body)
  end
end

function M.session_start(entry, envelope)
  local body = broadcast_session_body(entry, envelope)
  if body and body.kind == protocol.session_start.kind then return body end
end

-- The second return value names only a validated chunk delimiter. An
-- unmatched lookalike is ordinary traffic, unless it is itself in a chunk.
function M.reader()
  local opening
  local in_chunk = false
  return function(entry, envelope)
    -- Seeded rows are exact originals, never cooperative frame emissions.
    if entry.historical then return true end
    local body = broadcast_session_body(entry, envelope)
    local kind = body and M.frame_control(envelope.from, body)
    if kind then
      local same_session = opening and body.session_id == opening.session_id
        and body.producer_id == opening.producer_id
      local same_opening = same_session and body.resume_id == opening.resume_id
        and body.request_id == opening.request_id
      if kind == protocol.replay_start.kind and not in_chunk and same_opening then
        in_chunk = true
        return true, "start"
      elseif kind == protocol.replay_end.kind and in_chunk and same_opening then
        in_chunk = false
        return false, "end"
      elseif not in_chunk then
        if kind == protocol.session_start.kind then
          if start_shape(body) == "resume" then
            opening = { session_id = body.session_id, producer_id = body.producer_id,
              resume_id = body.resume_id, request_id = body.request_id }
          else
            opening = nil
          end
        elseif (kind == protocol.session_end.kind and same_session)
            or ((kind == protocol.resume_ended.kind or kind == protocol.transition_failed.kind) and same_opening) then
          opening = nil
        end
      end
    end
    return in_chunk
  end
end

return M
