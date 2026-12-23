-- The instruction files (AGENTS.md and the like) the lead read in a saved
-- session. A row names the run that read the file; only those of the lead's run
-- count, each file once. Every time the session was opened its runs started
-- anew, so runs are told apart per opening.

local chat = require("nefor.chat_protocol")
local graph = require("nefor.graph_protocol")
local replay = require("libs.sessions.replay")
local mag_run_bindings = require("libs.mag-run-bindings")

local M = {}

local function nonempty(value)
  return type(value) == "string" and value ~= ""
end

local function lead_notice(envelope, bindings, session_id, gate)
  local body = envelope.body
  local invocation = body.invocation
  return (envelope.from == gate or envelope.from == "engine")
    and type(invocation) == "table" and invocation.principal == "lead"
    and bindings.validate(invocation, session_id)
    and nonempty(body.notice_id) and nonempty(body.path) and nonempty(body.text)
end

-- Returns a function to call with every saved row in order. It returns a notice
-- to show, or nothing.
function M.reader(session_id, json_null, gate)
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
        and lead_notice(envelope, bindings, session_id, gate) and not seen[body.notice_id] then
      seen[body.notice_id] = true
      return { notice_id = body.notice_id, path = body.path, dir = body.dir or body.path, text = body.text }
    end
  end
end

return M
