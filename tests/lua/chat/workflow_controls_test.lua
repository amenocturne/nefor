local controls = require("frontend.chat.workflow_controls")
local queued_input = require("frontend.chat.queued_input")

local function eq(actual, expected, message)
  if actual ~= expected then
    error((message or "values differ") .. ": expected " .. tostring(expected)
      .. ", got " .. tostring(actual), 2)
  end
end

local function state(extra)
  local out = {
    entries = {}, input_value = "", runs = {}, escape_token_seq = 0,
  }
  for key, value in pairs(extra or {}) do out[key] = value end
  return out
end

local armed, decisions = controls.escape(state(), 100)
eq(#decisions, 1, "first Esc schedules one transition")
eq(decisions[1].kind, "schedule_escape_timeout")
eq(decisions[1].delay_ms, 600)
eq(armed.escape_token, 1)
eq(armed.escape_count, 1)

local stale, stale_decisions = controls.escape_timeout(armed, 999)
eq(stale, armed, "stale timeout preserves state identity")
eq(#stale_decisions, 0, "stale timeout is a no-op")

local no_queue, no_queue_decisions = controls.escape_timeout(armed, 1)
eq(no_queue.escape_token, nil, "matching timeout clears token")
eq(#no_queue_decisions, 0, "timeout without queue is a no-op")

local queued = queued_input.submit(state({ pending = true }), "queued", true)
queued.escape_token, queued.last_esc_ms = 4, 100
queued.escape_count = 1
local timed, timed_decisions = controls.escape_timeout(queued, 4)
eq(timed.escape_token, nil)
eq(timed_decisions[1].kind, "steer_queued")

local double = queued_input.submit(state({
  entries = { { text = "lead" }, { text = "tail" } },
  in_flight = 2,
  input_value = "draft",
  escape_token = 7,
  escape_token_seq = 7,
  escape_count = 1,
  last_esc_ms = 100,
}), "queued", true)
local stopped, stop_decisions, stop_meta = controls.escape(double, 650)
eq(stop_decisions[1].kind, "hard_stop_lead")
eq(stop_decisions[2].kind, "schedule_escape_timeout")
eq(stopped.escape_count, 2, "double Esc keeps the sequence armed for triple Esc")
eq(stopped.escape_token, 8, "double Esc replaces the first press's timeout token")
eq(stopped.input_value, "queued draft", "queue is restored before draft with one space")
eq(#stopped.entries, 2)
eq(stopped.entries[2].text, "tail")
eq(stopped.in_flight, 2, "tail ownership remains stable when a later queue is removed")
eq(stopped.queued_entry_id, nil)
eq(stopped.pending_user_echo_id, nil, "restoration clears durable echo ownership")
eq(stop_meta.restored_queue, true)

local after_stale, after_stale_decisions = controls.escape_timeout(stopped, 7)
eq(after_stale, stopped, "the first press's timeout cannot clear the triple-Esc window")
eq(#after_stale_decisions, 0)

local killed, kill_decisions = controls.escape(stopped, 700)
eq(killed.escape_token, nil, "triple Esc closes the gesture sequence")
eq(kill_decisions[1].kind, "hard_stop_lead")
eq(kill_decisions[2].kind, "terminate_all_workflows")

local runs = {
  lead = { principal = "lead" },
  worker = { principal = "subagent" },
  done = { principal = "subagent", completed_at_ms = 42 },
}
local lead_request = { scope = "one", run_id = "lead", turn_id = "turn-a" }
local _, one_lead_decisions = controls.confirm_termination(
  state({ runs = runs, active_turn_id = "turn-a" }), lead_request)
eq(#one_lead_decisions, 1, "lead stop emits only a turn decision")
eq(one_lead_decisions[1].kind, "hard_stop_lead")
eq(one_lead_decisions[1].turn_id, "turn-a")

local next_turn = queued_input.submit(state({
  runs = runs, active_turn_id = "turn-b", pending = true, input_value = "draft",
}), "next", true)
local stale_lead, stale_lead_decisions = controls.confirm_termination(next_turn, lead_request)
eq(#stale_lead_decisions, 0, "an old confirmation cannot stop the next turn on the same host")
eq(stale_lead.queued_entry_id, next_turn.queued_entry_id, "stale confirmation leaves next turn's queue alone")
eq(stale_lead.input_value, next_turn.input_value)
local _, idle_lead_decisions = controls.confirm_termination(state({ runs = runs }), lead_request)
eq(#idle_lead_decisions, 0, "an idle host is not an active turn")

local _, one_worker_decisions = controls.confirm_termination(
  state({ runs = runs }), { scope = "one", run_id = "worker" })
eq(one_worker_decisions[1].kind, "terminate_workflow")
eq(one_worker_decisions[1].run_id, "worker")

local _, done_decisions = controls.confirm_termination(
  state({ runs = runs }), { scope = "one", run_id = "done" })
eq(#done_decisions, 0, "completed workflow is not terminated")

local _, all_decisions = controls.confirm_termination(
  state({ runs = runs }), { scope = "all" })
local seen = {}
for _, decision in ipairs(all_decisions) do
  seen[decision.kind .. ":" .. tostring(decision.run_id or "")] = true
end
eq(seen["hard_stop_lead:"], true, "all hard-stops active lead")
eq(seen["terminate_all_workflows:"], true, "all terminates active non-leads")
eq(seen["terminate_workflow:lead"], nil, "lead is not killed through workflow adapter")
eq(seen["terminate_workflow:done"], nil, "completed workflow remains untouched")

local _, unconditional_all = controls.confirm_termination(state(), { scope = "all" })
eq(unconditional_all[1].kind, "hard_stop_lead",
  "terminate-all always takes the shared lead hard-stop path")
eq(unconditional_all[2].kind, "terminate_all_workflows",
  "terminate-all asks the workflow owner even without visible sidebar rows")

print("workflow_controls_test: all assertions passed")
