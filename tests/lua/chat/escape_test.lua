-- Repeated Esc, and the question whether to terminate a workflow.
local chat = require("nefor.chat_protocol")
local graph = require("nefor.graph_protocol")
local escape = require("frontend.chat.escape")
local queued_input = require("frontend.chat.queued_input")
local new_state = require("frontend.chat.state").new
local clock
tui = { now_ms = function() return clock end }

local function eq(actual, expected, message)
  if actual ~= expected then
    error((message or "values differ") .. ": expected " .. tostring(expected)
      .. ", got " .. tostring(actual), 2)
  end
end

local function press(state, now_ms)
  clock = now_ms
  return escape.pressed({}, state)
end
local function timeout(state, token) return escape.timeout({ token = token }, state) end
-- What the effects are, in order: the kinds of the messages, and "timer".
local function names(effects)
  local out = {}
  for i, effect in ipairs(effects) do
    out[i] = effect.kind == "dispatch_after" and "timer" or effect.body.kind
  end
  return table.concat(out, ", ")
end
local STOP_LEAD = chat.cancel_requested.kind
local TERMINATE = chat.workflows_terminate_requested.kind

local armed, effects = press(new_state(), 100)
eq(names(effects), "timer", "the first Esc only waits")
eq(effects[1].delay_ms, 600)
eq(effects[1].body.kind, chat.escape_timeout.kind)
eq(armed.escape_token, 1)
eq(armed.escape_count, 1)

local stale, stale_effects = timeout(armed, 999)
eq(stale, armed, "stale timeout preserves state identity")
eq(#stale_effects, 0, "stale timeout is a no-op")

local no_queue, no_queue_effects = timeout(armed, 1)
eq(no_queue.escape_token, nil, "matching timeout clears token")
eq(#no_queue_effects, 0, "timeout without queue is a no-op")

local queued = queued_input.submit(new_state { awaiting_answer = true }, "queued", true)
queued.escape_token, queued.last_esc_ms = 4, 100
queued.escape_count = 1
local timed, timed_effects = timeout(queued, 4)
eq(timed.escape_token, nil)
eq(names(timed_effects), chat.nudged.kind, "one Esc gives the lead what is queued")

local double = queued_input.submit(new_state {
  entries = { { text = "lead" }, { text = "tail" } },
  awaiting_answer = true,
  input_value = "draft",
  escape_token = 7,
  escape_token_seq = 7,
  escape_count = 1,
  last_esc_ms = 100,
}, "queued", true)
local stopped, stop_effects = press(double, 650)
eq(names(stop_effects), STOP_LEAD .. ", timer")
eq(stop_effects[1].body.drop_queued, true)
eq(stopped.escape_count, 2, "double Esc keeps the sequence armed for triple Esc")
eq(stopped.escape_token, 8, "double Esc replaces the first press's timeout token")
eq(stopped.input_value, "queued draft", "queue is restored before draft with one space")
eq(#stopped.entries, 2)
eq(stopped.entries[2].text, "tail")
eq(stopped.awaiting_answer, false)
eq(stopped.queued_entry_id, nil)
eq(stopped.sent_entry_id, nil, "restoration clears durable echo ownership")

local after_stale, after_stale_effects = timeout(stopped, 7)
eq(after_stale, stopped, "the first press's timeout cannot clear the triple-Esc window")
eq(#after_stale_effects, 0)

local killed, kill_effects = press(stopped, 700)
eq(killed.escape_token, nil, "triple Esc closes the gesture sequence")
eq(names(kill_effects), STOP_LEAD .. ", " .. TERMINATE)
eq(kill_effects[2].body.scope, "all")

-- While the lead is idle the second Esc asks which prompt to go back to.
local picking, pick_effects = press((press(new_state(), 100)), 200)
eq(picking.popup.variant, "rewind_picker")
eq(names(pick_effects), "timer")
local _, third = press(picking, 300)
eq(names(third), STOP_LEAD .. ", " .. TERMINATE, "the third press still stops everything")
local closed, closed_effects = press(picking, 5000)
eq(closed.popup, nil, "later, Esc only closes the picker")
eq(#closed_effects, 0)

local runs = {
  lead = { principal = "lead" },
  worker = { principal = "subagent" },
  done = { principal = "subagent", completed_at_ms = 42 },
}
local lead_request = { scope = "one", run_id = "lead", turn_id = "turn-a" }
local _, one_lead = escape.confirm_termination(
  new_state { runs = runs, active_turn_id = "turn-a" }, lead_request)
eq(names(one_lead), STOP_LEAD, "stopping the lead stops its turn only")
eq(one_lead[1].body.turn_id, "turn-a")

local next_turn = queued_input.submit(new_state {
  runs = runs, active_turn_id = "turn-b", awaiting_answer = true, input_value = "draft",
}, "next", true)
local stale_lead, stale_lead_effects = escape.confirm_termination(next_turn, lead_request)
eq(#stale_lead_effects, 0, "an old confirmation cannot stop the next turn on the same host")
eq(stale_lead, next_turn, "stale confirmation leaves the next turn alone")
local _, idle_lead = escape.confirm_termination(new_state { runs = runs }, lead_request)
eq(#idle_lead, 0, "an idle host is not an active turn")

local _, one_worker = escape.confirm_termination(new_state { runs = runs }, { scope = "one", run_id = "worker" })
eq(names(one_worker), TERMINATE .. ", " .. graph.kill_run.kind)
eq(one_worker[1].body.run_id, "worker")
eq(one_worker[2].body.run_id, "worker")

local _, done = escape.confirm_termination(new_state { runs = runs }, { scope = "one", run_id = "done" })
eq(#done, 0, "completed workflow is not terminated")

for _, shown in ipairs { runs, {} } do
  local _, all = escape.confirm_termination(new_state { runs = shown }, { scope = "all" })
  eq(names(all), STOP_LEAD .. ", " .. TERMINATE,
    "terminating all asks the workflows' owner, also without rows in the sidebar")
  eq(all[2].body.scope, "all")
end

print("escape_test: all assertions passed")
