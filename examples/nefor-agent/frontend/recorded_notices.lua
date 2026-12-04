-- Restore lead instruction notices from recorded broadcast rows. Bind them
-- to the original producer and run, and show each notice once per session.

local chat = require("nefor.chat_protocol")
local graph = require("nefor.graph_protocol")
local replay = require("libs.sessions.replay")
local mag_run_bindings = require("libs.mag-run-bindings")

local M = {}

local function nonempty(value)
  return type(value) == "string" and value ~= ""
end

local function lead_notice(envelope, bindings, session_id)
  local body = envelope.body
  local invocation = body.invocation
  return envelope.from == "engine"
    and type(invocation) == "table" and invocation.principal == "lead"
    and bindings.validate(invocation, session_id)
    and nonempty(body.notice_id) and nonempty(body.path) and nonempty(body.text)
end

-- Called only for decoded historical broadcast events in record order.
function M.reader(session_id, json_null)
  assert(nonempty(session_id), "recorded notices require a session ID")
  local seen, bindings, producer = {}, mag_run_bindings.new(), nil
  return function(row, envelope)
    local body = envelope.body
    local source = replay.original_producer(row, envelope, json_null)
    if source and source ~= producer then
      -- MAG scopes are producer-local; notice IDs deduplicate session-wide.
      bindings, producer = mag_run_bindings.new(), source
    elseif body.kind == graph.run_started.kind then
      bindings.bind(body, envelope.from)
    elseif body.kind == chat.instruction_notice.kind
        and lead_notice(envelope, bindings, session_id) and not seen[body.notice_id] then
      seen[body.notice_id] = true
      return { notice_id = body.notice_id, path = body.path, dir = body.dir or body.path, text = body.text }
    end
  end
end

return M
