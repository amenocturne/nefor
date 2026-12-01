package.preload["nefor-tui"] = function()
  local sentinel = {}
  return { widget = {}, util = { NIL = sentinel,
    shallow_merge = function(base, patch)
      local result = {}
      for k, v in pairs(base) do result[k] = v end
      for k, v in pairs(patch) do
        if v == sentinel then result[k] = nil else result[k] = v end
      end
      return result
    end,
    bordered_box = function() end,
  } }
end
local handlers = require("libs.chat.controller").default_handlers()
local fail = handlers["sessions.transition_failed"]
local message = { operation = "resume", session_id = "selected", request_id = "resume-1",
  message = "Session reconstruction is incomplete: reader failed: EIO" }
local loading = { session_id = "selected", request_id = "resume-1", replayed = 64 }
local state = { session_id = "selected", entries = {}, pending = true,
  replay_mode = true, resume_loading = loading }
local stale = fail({ session_id = "selected", request_id = "stale" }, state)
assert(stale == state)
local next_state, effects = fail(message, state)
assert(next_state.session_id == "selected", "no fictitious rollback")
assert(next_state.resume_loading == nil and next_state.replay_mode == nil)
assert(next_state.pending == false and #effects == 0)
assert(next_state.entries[1].message == message.message)
assert(fail(message, next_state) == next_state, "duplicate failure inert")
local before = { session_id = "old", entries = {}, pending = true,
  pending_session_transition = { request_id = "resume-1" } }
local rejected = fail(message, before)
assert(rejected.session_id == "old" and rejected.pending_session_transition == nil)
assert(rejected.entries[1].message == message.message)

local cold = handlers["sessions.session_start"]({ session_id = "cold", from_resume = true, request_id = "startup", resume_id = "cold-opening" },
  { entries = {}, runs = {}, usage = {} })
assert(cold.resume_loading.session_id == "cold" and cold.replay_mode == true)
local cold_failed = fail({ operation = "resume", session_id = "cold", request_id = "startup", resume_id = "cold-opening", message = "incomplete: EIO" }, cold)
assert(cold_failed.resume_loading == nil and cold_failed.replay_mode == nil)
assert(cold_failed.entries[#cold_failed.entries].message == "incomplete: EIO")

-- The status line follows the running gate, not session lifecycle or history.
local start = handlers["sessions.session_start"]
local changed = handlers["tool-gate.mode_changed"]
local yolo = changed({ mode = "yolo" }, { entries = {}, runs = {}, gate_mode = "safe" })
local fresh = start({ session_id = "new-yolo" }, yolo)
assert(fresh.gate_mode == "yolo")
local safe = changed({ mode = "safe" }, fresh)
local next_new = start({ session_id = "new-safe" }, safe)
assert(next_new.gate_mode == "safe")

local resume = { session_id = "legacy", from_resume = true, resume_id = "current-opening" }
local loading_mode = start(resume, next_new)
local replaying = handlers["sessions.replay.start"](resume, loading_mode)
assert(changed({ mode = "yolo" }, replaying) == replaying)
local between = handlers["sessions.replay.end"](resume, replaying)
assert(between.gate_mode == "safe" and between.replay_mode == true)
local switched = changed({ mode = "auto" }, between)
assert(switched.gate_mode == "auto", "accept live switches between replay chunks")
local next_chunk = handlers["sessions.replay.start"](resume, switched)
assert(changed({ mode = "safe" }, next_chunk) == next_chunk)
local complete = handlers["sessions.resume_done"]
assert(complete(resume, next_chunk) == next_chunk, "even a matching marker is inert inside a replay chunk")
local drained = handlers["sessions.replay.end"](resume, next_chunk)
assert(complete({ session_id = "legacy", resume_id = "older-opening" }, drained) == drained)
assert(complete({ session_id = "legacy" }, drained) == drained)
local done = complete(resume, drained)
assert(done.resume_loading == nil and done.replay_mode == nil and complete(resume, done) == done)
assert(done.gate_mode == "auto" and changed({ mode = "safe" }, done).gate_mode == "safe")

-- A host that ended cannot produce a canonical echo for a subsequent submit.
local pending = handlers["chat.input.submit"]({ _event_source = "startup", text = "try again", submission_id = "after" }, { entries = {} })
assert(pending.pending and pending.pending_submission_ids[1] == "after")
local rejected_input = handlers["chat.error.append"]({ submission_id = "after", title = "Lead unavailable",
  message = "Lead host has ended; open a new session", retryable = false }, pending)
assert(not rejected_input.pending and rejected_input.entries[2].message == "Lead host has ended; open a new session")
