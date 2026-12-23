-- Opening a saved session from the chat: leaving, being refused, and opening.
tui = { now_ms = function() return 0 end, scroll_to = function() end, scroll_into_view = function() end }
local controller = require("frontend.chat.controller")
local session = require("nefor.session_protocol")
local chat = require("nefor.chat_protocol")
local reduce = controller.build()

local live = reduce(session.session_start { session_id = "old" }, require("frontend.chat.state").new())
assert(live.session_id == "old" and not live.opening)

local leaving, effects = require("frontend.chat.opening").open(live, "resume", "selected")
local request = effects[1].request
assert(#effects == 1 and effects[1].kind == "switch_session" and request.resume == "selected")
assert(type(request.request_id) == "string" and request.request_id == leaving.opening.request_id)
local refused = require("frontend.chat.opening").wrap(reduce)(
  { kind = require("frontend.chat.opening_messages").switch_refused, message = "disk unavailable" }, leaving)
assert(refused.session_id == "old" and not refused.opening, "a refusal leaves the session usable")
assert(#refused.entries == 1 and refused.entries[1].kind == "error")
assert(refused.entries[1].title == "Session switch failed" and refused.entries[1].message == "disk unavailable")

local waiting = require("frontend.chat.state").new {
  opening = { operation = "resume", session_id = "selected", request_id = "r" } }
local reading = reduce(session.session_start { session_id = "selected", from_resume = true }, waiting)
assert(reading.session_id == "selected" and reading.opening, "a saved session is not usable until its rows are read")
assert(reduce({ kind = "tool-gate.mode_changed", mode = "auto" }, reading).gate_mode == "auto")
local done = reduce(session.resume_ended { session_id = "selected", resume_id = "opening-1" }, reading)
assert(not done.opening and done.completed_resume_id == "opening-1")

-- A host that ended cannot produce a canonical echo for a subsequent submit.
local submitted = reduce(chat.submitted { _event_source = "startup", text = "try again", submission_id = "after" },
  require("frontend.chat.state").new())
assert(submitted.awaiting_answer and submitted.sent_submission_ids[1] == "after")
local rejected_input = reduce(chat.error_appended { submission_id = "after", title = "Lead unavailable",
  message = "Lead host has ended; open a new session", retryable = false }, submitted)
assert(not rejected_input.awaiting_answer and rejected_input.entries[2].message == "Lead host has ended; open a new session")
