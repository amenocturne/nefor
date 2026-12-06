tui = {}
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
local controller = require("libs.chat.controller")
local handlers = controller.default_handlers()
local function apply(kind, body, state) return handlers["sessions." .. kind](body, state) end
-- Model a private replacement at the lifecycle reducer boundary, without a bus.
local initial = { entries = {}, runs = {}, usage = {}, gate_mode = "safe", session_switch_supported = true }
local fresh = apply("session_start", { session_id = "old", producer_id = "sessions-1" }, initial)
local opening = { session_id = "selected", producer_id = "sessions-1",
  resume_id = "opening-1", from_resume = true, count = 100 }
local function with(patch)
  local result = {}
  for k, v in pairs(opening) do result[k] = v end
  for k, v in pairs(patch) do result[k] = v or nil end
  return result
end
local pending, effects = controller.lifecycle_context.request_session_resume(fresh, opening.session_id)
assert(#effects == 1)
local request = effects[1]
assert(request.kind == "session_switch" and request.session_id == opening.session_id)
assert(type(request.request_id) == "string" and request.request_id ~= "")
assert(request.request_id == pending.pending_session_transition.request_id and not pending.resume_loading)
opening.request_id = request.request_id
local failure = { session_id = "selected", producer_id = "sessions-1", request_id = opening.request_id,
  operation = "resume", before_activation = true, message = "disk unavailable" }
assert(apply("session_start", with { session_id = "other" }, pending) == pending)
assert(apply("session_start", with { from_resume = false, resume_id = false }, pending) == pending)
assert(apply("session_start", with { resume_id = false }, pending) == pending)
assert(apply("transition_failed", with { operation = "new", message = "wrong operation" }, pending) == pending)
local rejected = apply("transition_failed", failure, pending)
assert(rejected.session_id == "old" and rejected.pending_session_transition == nil)
assert(rejected.entries[1].message == failure.message)
assert(apply("session_start", opening, rejected) == rejected, "rejected request cannot open later")

local old_end = { session_id = "old", producer_id = "sessions-1" }
assert(apply("session_end", { session_id = "old", producer_id = "other" }, pending) == pending)
local ended = apply("session_end", old_end, pending)
assert(ended.session_producer_id == nil and ended.pending_session_transition == pending.pending_session_transition)
assert(apply("session_end", old_end, ended) == ended)
local accepted = apply("session_start", opening, ended)
assert(accepted.session_id == "selected" and accepted.resume_loading.replayed == 0)
assert(accepted.pending_session_transition == nil)
assert(apply("session_start", opening, accepted) == accepted)
assert(apply("session_end", old_end, accepted) == accepted)
assert(apply("transition_failed", failure, accepted) == accepted, "preactivation failure cannot abort an opening")

for _, mismatch in ipairs {
  { session_id = false }, { session_id = "other" }, { producer_id = false }, { producer_id = "other" },
  { request_id = false }, { request_id = "other" }, { resume_id = false }, { resume_id = "other" },
} do
  for _, kind in ipairs { "resume_loading", "replay.start", "replay.progress", "resume_done", "transition_failed" } do
    local msg = with(mismatch)
    msg.replayed, msg.operation, msg.message = 99, "resume", "stale"
    assert(apply(kind, msg, accepted) == accepted, kind)
  end
end
local chunk = apply("replay.start", opening, accepted)
assert(chunk.replay_chunk_active and chunk.resume_loading.total == 100)
assert(apply("replay.start", opening, chunk) == chunk)
assert(apply("replay.end", with { request_id = false }, chunk) == chunk)
assert(apply("replay.end", with { producer_id = "other" }, chunk) == chunk)
assert(apply("resume_done", opening, chunk) == chunk)
local mode = handlers["tool-gate.mode_changed"]
assert(mode({ mode = "auto" }, chunk) == chunk)
local gap = apply("replay.end", opening, chunk)
assert(gap.replay_mode and not gap.replay_chunk_active)
assert(mode({ mode = "auto" }, gap).gate_mode == "auto", "live gate traffic between chunks still works")
local progress = apply("replay.progress", with { replayed = 50, total = 100 }, gap)
assert(progress.resume_loading.replayed == 50 and progress.resume_loading.total == 100)
assert(apply("replay.progress", with { replayed = 2 }, progress).resume_loading.replayed == 50)
assert(apply("resume_loading", opening, progress).resume_loading.replayed == 50)
local failed = apply("transition_failed", with { operation = "resume", message = "reader failed" }, progress)
assert(failed.session_id == "selected" and not failed.resume_loading and not failed.replay_mode and not failed.resume_opening)
assert(#failed.entries == 1 and failed.entries[1].kind == "error")
assert(failed.entries[1].title == "Session switch failed" and failed.entries[1].message == "reader failed")

local second = apply("replay.start", opening, progress)
assert(second.replay_chunk_active and second.resume_loading.replayed == 50)
local done = apply("resume_done", opening, apply("replay.end", opening, second))
assert(not done.resume_loading and not done.replay_mode and not done.resume_opening)
assert(apply("resume_done", opening, done) == done)
assert(apply("replay.start", opening, done) == done)
local final = apply("session_end", opening, done)
assert(final.session_producer_id == nil, "active end is independent of the completed opening")

-- Cold startup can offer a correlated opening before the UI requested anything.
local cold = apply("session_start", opening, initial)
assert(cold.resume_loading and cold.replay_mode)
assert(apply("resume_done", opening, cold).resume_loading == nil, "seeded import need not have chunks")
local cold_failed = apply("transition_failed", with { operation = "resume", message = "reader failed" }, cold)
assert(cold_failed.session_id == "selected" and not cold_failed.resume_loading and not cold_failed.replay_mode)
assert(cold_failed.entries[1].message == "reader failed")
local unrequested = with { request_id = false }
local requestless = apply("session_start", unrequested, initial)
assert(apply("resume_done", opening, requestless) == requestless, "unexpected request ID is not a wildcard")
assert(apply("resume_done", unrequested, requestless).resume_loading == nil)

-- A host that ended cannot produce a canonical echo for a subsequent submit.
local submitted = handlers["chat.input.submit"]({ _event_source = "startup", text = "try again", submission_id = "after" }, { entries = {} })
assert(submitted.pending and submitted.pending_submission_ids[1] == "after")
local rejected_input = handlers["chat.error.append"]({ submission_id = "after", title = "Lead unavailable",
  message = "Lead host has ended; open a new session", retryable = false }, submitted)
assert(not rejected_input.pending and rejected_input.entries[2].message == "Lead host has ended; open a new session")
