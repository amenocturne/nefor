-- What the chat shows of a saved session. The recorder has read the session's
-- rows; this picks those the chat needs and returns them as one list, which
-- chat/private_switch.lua turns into the transcript:
--
--   session_start, facts · instruction files · workflow results, resume_done
--
-- Tool output, provider traffic and everything else in the file stay out of it.

local event = require("core.event")
local conversation = require("nefor.conversation_protocol")
local chat = require("nefor.chat_protocol")
local graph = require("nefor.graph_protocol")
local screen = "nefor-tui"
local session = require("nefor.session_protocol")
local replay = require("libs.sessions.replay")
local images = require("libs.conversation-manager.image-occurrences")
local image = require("nefor.image_media")
local recorded_notices = require("frontend.recorded_notices")
local messages = require("frontend.chat.opening_messages")

local M = {}

-- The kinds the screen is restored from; no other saved row is copied for it.
local shown = {
  [conversation.fact_recorded.kind] = true, [chat.graph_result_appended.kind] = true,
  [chat.instruction_notice.kind] = true, [graph.run_started.kind] = true,
  [session.session_start.kind] = true,
}

local function frame(envelope, body)
  local payload = {}
  for key, value in pairs(body or envelope.body) do payload[key] = value end
  return { from = envelope.from, body = payload }
end

-- Images are saved whole. The chat only says that there was one.
local function display_fact(fact)
  local chunk = fact.kind == "content_chunk_appended" and fact.chunk
  if (chunk and chunk.kind == "structured" and image.is_image_media(chunk.data))
      or (fact.kind == "tool_result_recorded" and image.is_image_media(fact.result)) then
    return images.recorded_event(fact)
  end
  return fact
end

-- How a workflow ended, as it was told to the screen. Only what the chat draws
-- is copied.
local function saved_graph_result(row, message)
  local b = message.body
  if row.target ~= screen or message.decoded.from ~= "engine"
      or message.kind ~= chat.graph_result_appended.kind
      or type(b.run_id) ~= "string" or b.run_id == "" or type(b.status) ~= "string" then return end
  local nodes = {}
  for _, node in ipairs(type(b.nodes) == "table" and b.nodes or {}) do
    if type(node) == "table" and type(node.id) == "string" then
      nodes[#nodes + 1] = { id = node.id, role = type(node.role) == "string" and node.role or nil }
    end
  end
  local body = chat.graph_result_appended {
    run_id = b.run_id, status = b.status, nodes = nodes,
    duration_ms = type(b.duration_ms) == "number" and b.duration_ms or nil,
  }
  for _, key in ipairs { "run_name", "invocation_label", "invocation_kind", "error" } do
    if type(b[key]) == "string" then body[key] = b[key] end
  end
  return body
end

function M.prepare(rows, opening, done, json_null)
  if replay.event_control(opening) ~= session.session_start.kind or opening.body.from_resume ~= true
      or replay.event_control(done) ~= session.resume_ended.kind
      or not replay.same_opening(opening.body, done.body) then
    return nil, "cold open requires a matching session_start and resume_done"
  end
  if done.body.replayed ~= #rows then return nil, "resume_done does not cover the imported prefix" end

  local frames, graph_timeline = { frame(opening) }, false
  local observe_notice = recorded_notices.reader(opening.body.session_id, json_null)
  for _, row in ipairs(rows) do
    if shown[event.kind(row)] and (replay.broadcast_step(row, json_null)
        or (row.origin == "step" and row.target == screen)) then
      local message = event.decode(row)
      if message and message.decoded.type == "event" then
        local body
        if row.target == screen then
          body = saved_graph_result(row, message)
          if body then graph_timeline = true end
        elseif message.decoded.from == "conversation-manager" and message.kind == conversation.fact_recorded.kind
            and not message.body.duplicate then
          body = conversation.fact_recorded {
            session_id = message.body.session_id, event = display_fact(message.body.event),
          }
        else
          body = observe_notice(row, message.decoded)
          if body then body.kind = messages.saved_notice end
        end
        if body then frames[#frames + 1] = frame(message.decoded, body) end
      end
    end
  end
  -- A workflow result has its place between the messages.
  if graph_timeline then
    table.insert(frames, 2, frame({ from = "frontend" }, { kind = messages.saved_in_order }))
  end
  frames[#frames + 1] = frame(done)
  return frames
end

return M
