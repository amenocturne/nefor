-- Prepare the private TUI view of a saved session before opening it. Project
-- eligible rows from the recorder's imported prefix into connector frames
-- bounded by matching session-start and resume-completion markers.

local event = require("core.event")
local conversation = require("nefor.conversation_protocol")
local session = require("nefor.session_protocol")
local replay = require("libs.sessions.replay")
local images = require("libs.conversation-manager.image-occurrences")
local image = require("nefor.image_media")
local recorded_notices = require("frontend.recorded_notices")
local restore = require("chat.restore_contract")
local connector = require("frontend.connector")

local M = {}

local function frame(envelope, body)
  return { type = "event", from = envelope.from, ts = envelope.ts, body = body or envelope.body }
end

local function wire_event(fact)
  local chunk = fact.kind == "content_chunk_appended" and fact.chunk
  if (chunk and chunk.kind == "structured" and image.is_image_media(chunk.data))
      or (fact.kind == "tool_result_recorded" and image.is_image_media(fact.result)) then
    return images.recorded_event(fact)
  end
  return fact
end

-- Prepare the private view of the same rows the recorder will seed. The
-- returned closure keeps only admitted wire strings, not mutable envelopes.
function M.prepare(rows, opening, done, json_null, prepare)
  prepare = prepare or function(envelope)
    local wire, reason = connector.prepare(envelope)
    if not wire then return nil, reason end
    local accepted, parse_error = nefor.engine.check_ncp_envelope(wire)
    if not accepted then return nil, parse_error end
    return wire
  end
  if replay.event_control(opening) ~= session.session_start.kind or opening.body.from_resume ~= true
      or replay.event_control(done) ~= session.resume_ended.kind
      or not replay.same_opening(opening.body, done.body) then
    return nil, "cold open requires a matching session_start and resume_done"
  end
  if done.body.replayed ~= #rows then return nil, "resume_done does not cover the imported prefix" end

  local correlation = restore.identity(opening.body)
  local first, err = prepare(frame(opening))
  if not first then return nil, "private session start rejected at session line 1: " .. err end
  local last
  last, err = prepare(frame(done))
  if not last then return nil, ("private resume completion rejected at session line %d: %s"):format(#rows + 1, err) end
  local frames = { first }
  local observe_notice = recorded_notices.reader(opening.body.session_id, json_null)
  for index, row in ipairs(rows) do
    if replay.broadcast_step(row, json_null) then
      local message = event.decode(row)
      if message and message.decoded.type == "event" then
        local body
        if message.decoded.from == "conversation-manager" and message.kind == conversation.fact_recorded.kind
            and not message.body.duplicate then
          body = conversation.fact_recorded {
            _restore = correlation, session_id = message.body.session_id, event = wire_event(message.body.event),
          }
        else
          body = observe_notice(row, message.decoded)
          if body then body.kind, body._restore = restore.notice, correlation end
        end
        if body then
          local wire, reason = prepare(frame(message.decoded, body))
          if not wire then
            return nil, ("private restore frame rejected at session line %d: %s"):format(index + 1, reason)
          end
          frames[#frames + 1] = wire
        end
      end
    end
  end
  frames[#frames + 1] = last
  local completed_at = done.ts
  return function(send_prepared, send)
    for index, wire in ipairs(frames) do
      local ok, failure = send_prepared(wire)
      if not ok then
        if index == 1 then return nil, failure end
        local reported, report_error = send(frame({ from = "frontend", ts = completed_at }, {
          kind = restore.failed, _restore = correlation, message = failure,
        }))
        return nil, reported and failure or (failure .. "; cannot report to TUI: " .. report_error), reported
      end
    end
    return true
  end
end

return M
