-- Starts the lead: the graph of mag/lead.mag, which runs until nefor ends.
--
--   session_start ──> MAG compiles it ──> MAG runs it
--
-- What the user says goes to it by itself, through its node `user` (nodes/user.lua), also what
-- was said before it ran. So this actor has nothing more to do, unless the graph ends: a lead
-- whose program is wrong, or whose conversation can't be read, says so and takes no prompts.
local chat = require("nefor.chat_protocol")
local envelope = require("core.envelope")
local event = require("core.event")
local graph = require("nefor.graph_protocol")
local lead = require("nefor.lead_protocol")
local program = require("libs.mag-workspace.program")
local session = require("nefor.session_protocol")
local unanswered = require("nefor.unanswered")

local NAME, LOADING = "lead", "lead-program"

-- `opts`:
--
--   root, compiler    the config's folder, and how its programs are compiled, as
--                     mag-workspace/program.lua takes it
--   session_id()      of the session that is open
--   model             what a run has to know of the model of the settings. The user node says
--                     which one is really used
return function(opts)
  local why_ended

  local function tell_mag(body) envelope.emit_as(NAME, "mag", body) end
  local function say_that_it_ended() envelope.emit_as(NAME, nil, lead.ended { message = why_ended }) end
  local function ended(reason)
    why_ended = reason
    say_that_it_ended()
  end

  local function compile()
    local _ <close> = unanswered.on_error(ended)
    local request = program.compile_request(LOADING, opts.root, "mag/lead.mag", opts.compiler)
    -- MAG keeps it and answers with its name, so that the session doesn't have all of it.
    request.keep = true
    tell_mag(request)
  end

  local function start(compiled)
    local _ <close> = unanswered.on_error(ended)
    local session_id = opts.session_id()
    tell_mag(graph.execute { id = lead.RUN, run_id = lead.RUN, run_name = "lead", principal = "lead",
      session_id = session_id, conversation_id = session_id, kept = compiled, model_snapshot = opts.model })
  end

  local on = {
    [session.session_start.kind] = compile,
    [graph.loaded.kind] = function(loaded)
      if loaded.in_reply_to == LOADING then start(loaded.hash) end
    end,
    [graph.error.kind] = function(refused)
      if refused.in_reply_to == LOADING or refused.in_reply_to == lead.RUN then ended(refused.message) end
    end,
    -- A run is killed when nefor ends.
    [graph.run_result.kind] = function(result)
      if result.run_id ~= lead.RUN or result.status == "killed" then return end
      ended(result.error or result.result.value.message)
    end,
    [chat.submitted.kind] = function()
      if why_ended then say_that_it_ended() end
    end,
  }

  return { name = NAME, receive_msg = function(entry)
    if entry.target then return end
    local message = event.decode(entry)
    if message and on[message.kind] then on[message.kind](message.body) end
  end }
end
