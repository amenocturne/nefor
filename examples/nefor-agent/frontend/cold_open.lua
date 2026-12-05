-- Prepare the private TUI view of a saved session before opening it. Project
-- eligible rows from the recorder's imported prefix into connector frames
-- bounded by matching session-start and resume-completion markers.

local event = require("core.event")
local conversation = require("nefor.conversation_protocol")
local chat = require("nefor.chat_protocol")
local screen = "nefor-tui"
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

-- The workflow emitted this receipt for the screen, not as a raw MAG terminal.
-- Copy only what the result block renders; never read the artifact it names.
local function saved_graph_result(row, message, correlation)
  local b = message.body
  if row.target ~= screen or message.decoded.from ~= "engine"
      or message.kind ~= chat.graph_result_appended.kind or b._restore ~= nil
      or type(b.run_id) ~= "string" or b.run_id == "" or type(b.status) ~= "string" then return end
  local nodes = {}
  for _, node in ipairs(type(b.nodes) == "table" and b.nodes or {}) do
    if type(node) == "table" and type(node.id) == "string" then
      nodes[#nodes + 1] = { id = node.id, role = type(node.role) == "string" and node.role or nil }
    end
  end
  local body = chat.graph_result_appended {
    _restore = correlation, run_id = b.run_id, status = b.status, nodes = nodes,
    duration_ms = type(b.duration_ms) == "number" and b.duration_ms or nil,
  }
  for _, key in ipairs { "run_name", "invocation_label", "invocation_kind", "error" } do
    if type(b[key]) == "string" then body[key] = b[key] end
  end
  if type(b.output) == "string" and b.output:sub(1, 13) == "output_path: " then body.output = b.output end
  return body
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
  local frames, first_graph_line = { first }, nil
  local observe_notice = recorded_notices.reader(opening.body.session_id, json_null)
  for index, row in ipairs(rows) do
    if replay.broadcast_step(row, json_null) or (row.origin == "step" and row.target == screen) then
      local message = event.decode(row)
      if message and message.decoded.type == "event" then
        local body
        if row.target == screen then
          body = saved_graph_result(row, message, correlation)
          if body then first_graph_line = first_graph_line or index + 1 end
        elseif message.decoded.from == "conversation-manager" and message.kind == conversation.fact_recorded.kind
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
  if first_graph_line then
    local marker, reason = prepare(frame({ from = "frontend", ts = opening.ts }, {
      kind = restore.graph_timeline, _restore = correlation,
    }))
    if not marker then
      return nil, ("private graph timeline rejected at session line %d: %s"):format(first_graph_line, reason)
    end
    table.insert(frames, 2, marker)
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
