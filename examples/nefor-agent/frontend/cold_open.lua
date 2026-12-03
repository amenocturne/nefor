local event = require("core.event")
local conversation = require("nefor.conversation_protocol")
local session = require("nefor.session_protocol")
local replay = require("libs.sessions.replay")
local images = require("libs.conversation-manager.image-occurrences")
local image = require("nefor.image_media")
local recorded_notices = require("frontend.recorded_notices")
local restore = require("chat.restore_contract")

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

-- Only call after import admission. The prefix is seed_log's exact rows, not
-- a second source of authority. No manager, provider, or screen replay here.
function M.send(rows, opening, done, send)
  if replay.event_control(opening) ~= session.session_start.kind or opening.body.from_resume ~= true
      or replay.event_control(done) ~= session.resume_ended.kind
      or not replay.same_opening(opening.body, done.body) then
    return nil, "cold open requires a matching session_start and resume_done"
  end
  if done.body.replayed ~= #rows then return nil, "resume_done does not cover the imported prefix" end

  local correlation = restore.identity(opening.body)
  local ok, err = send(frame(opening))
  if not ok then return nil, err end
  local function finish(ok, err)
    if ok then return true end
    local reported, report_error = send(frame({ from = "frontend", ts = done.ts }, {
      kind = restore.failed, _restore = correlation, message = err,
    }))
    return nil, reported and err or (err .. "; cannot report to TUI: " .. report_error), reported
  end

  local observe_notice = recorded_notices.reader(opening.body.session_id)
  for _, row in ipairs(rows) do
    if row.historical and replay.broadcast_step(row) then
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
          ok, err = send(frame(message.decoded, body))
          if not ok then return finish(ok, err) end
        end
      end
    end
  end
  return finish(send(frame(done)))
end

return M
