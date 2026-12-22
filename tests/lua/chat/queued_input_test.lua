local queued_input = require("frontend.chat.queued_input")

local function eq(actual, expected, message)
  if actual ~= expected then
    error((message or "values differ") .. ": expected " .. tostring(expected)
      .. ", got " .. tostring(actual), 2)
  end
end

local new_state = require("frontend.chat.state").new
local initial = new_state { entries = {}, input_value = "", in_flight = nil }
local direct = queued_input.submit(initial, "first", false, "submit-first")
eq(#direct.entries, 1)
eq(direct.sent_submission_ids[1], "submit-first")
eq(direct.sent_entry_id, direct.entries[1].local_id)

local observed_cli = queued_input.observe_external_submit(initial, "from cli", "submit-cli")
eq(#observed_cli.entries, 1, "bus submit becomes visible before durable projection")
eq(observed_cli.entries[1].text, "from cli")
eq(observed_cli.sent_submission_ids[1], "submit-cli")
local observed_interactive = queued_input.observe_external_submit(
  direct, "first", "submit-first")
eq(#observed_interactive.entries, 1, "interactive optimistic entry is not duplicated")

eq(queued_input.is_queued_entry({ queued_entry_id = nil }, { role = "assistant" }), false,
  "entries without local identity cannot match an absent queue owner")
eq(queued_input.is_queued_entry({ queued_entry_id = "queued-owner" },
  { local_id = "queued-owner" }), true, "queue ownership requires matching string identities")

local interleaved = {
  entries = { direct.entries[1], { role = "system", text = "result" } },
  sent_submission_ids = direct.sent_submission_ids,
  sent_entry_id = direct.sent_entry_id,
}
local unrelated, unrelated_match = queued_input.reconcile_echo(
  interleaved, { "submit-other" }, "other-message", "other-turn")
eq(unrelated_match, false, "equal text cannot acknowledge a different submission identity")
eq(unrelated.entries[1].message_id, nil)
local reconciled, matched = queued_input.reconcile_echo(
  interleaved, { "submit-first" }, "message-first", "turn-first")
eq(matched, true)
eq(#reconciled.entries, 2, "identity ownership survives non-tail interleaving")
eq(reconciled.sent_submission_ids, nil)
eq(reconciled.entries[2].message_id, "message-first",
  "canonical acknowledgement moves the owned row to the causal tail")

local queued = queued_input.submit(
  { entries = direct.entries, awaiting_answer = true }, "queued", true, "submit-queued")
eq(#queued.entries, 2)
local queued_id = queued.queued_entry_id
eq(queued_id, queued.entries[2].local_id)
queued.entries[3] = { role = "system", text = "interleaved" }
queued.in_flight = 3
local accepted, changed = queued_input.accept_steered(queued)
eq(changed, true)
eq(#accepted.entries, 3, "promotion keeps the optimistic row")
eq(accepted.entries[2].text, "interleaved")
eq(accepted.entries[3].text, "queued", "promotion moves the row to the causal tail")
eq(accepted.entries[3].local_id, queued_id, "promotion preserves stable ownership")
eq(accepted.in_flight, 2)
eq(accepted.queued_entry_id, nil)
eq(accepted.sent_entry_id, queued_id)

local after_accept, echo_owned = queued_input.reconcile_echo(
  accepted, { "submit-queued" }, "message-queued", "turn-queued")
eq(echo_owned, true, "canonical append acknowledges the promoted optimistic owner")
eq(#after_accept.entries, 3, "acknowledgement must not delete the promoted row")
eq(after_accept.entries[3].text, "queued")
eq(after_accept.entries[3].message_id, "message-queued")

local identified = queued_input.submit(
  new_state { entries = {} }, "identified", false, "submit-identified")
identified = select(1, queued_input.reconcile_echo(
  identified, { "submit-identified" }, "message-identified", "turn-identified"))
eq(identified.entries[1].message_id, "message-identified")
eq(identified.entries[1].turn_id, "turn-identified")

local duplicate = queued_input.submit(
  after_accept, "queued", false, "submit-duplicate")
eq(#duplicate.entries, 4, "identical text creates a distinct optimistic entry")
eq(duplicate.entries[3].local_id == duplicate.entries[4].local_id, false)
local duplicate_state, duplicate_ack = queued_input.reconcile_echo(
  duplicate, { "submit-queued" }, "message-wrong", "turn-wrong")
eq(duplicate_ack, false, "an earlier equal-text submission cannot claim the new owner")
eq(#duplicate_state.entries, 4)

local restore_source = queued_input.submit(new_state {
  entries = { { role = "user", text = "lead" }, { role = "system", text = "tail" } },
  input_value = "draft",
}, "queued", true, "submit-restore")
local restored, did_restore = queued_input.restore(restore_source)
eq(did_restore, true)
eq(#restored.entries, 2)
eq(restored.entries[2].text, "tail")
eq(restored.input_value, "queued draft")

local restore_empty_source = queued_input.submit(new_state {
  entries = { { role = "user", text = "lead" } }, input_value = "",
}, "queued", true, "submit-empty")
local restored_empty = queued_input.restore(restore_empty_source)
eq(restored_empty.input_value, "queued ",
  "restoring into an empty prompt leaves a space ready for continued typing")

print("queued_input_test: all assertions passed")

-- Prefix receipt and hard-stop restoration cannot claim a later submission.
do
  local state = queued_input.submit(new_state { entries = {} }, "one", true, "fifo-one")
  state = queued_input.submit(state, "two", true, "fifo-two")
  state = select(1, queued_input.reconcile_echo(state, { "fifo-one" }, "m-one", "turn", "one"))
  eq(state.entries[#state.entries].message_id, "m-one")
  local restored_suffix = select(1, queued_input.restore(state))
  eq(restored_suffix.input_value, "two ", "hard stop restores only the uncommitted suffix")
  eq(#restored_suffix.entries, 1, "canonical prefix remains exactly once")
  eq(restored_suffix.entries[1].text, "one")
end

-- A grouped row still holds distinct submissions, including multiline text.
do
  local state = queued_input.submit(new_state { entries = {}, awaiting_answer = true, turn_started_at = 0 },
    "in flight", false, "echo")
  state = queued_input.submit(state, "same\ntext", true, "first")
  state = queued_input.submit(state, "same\ntext", true, "second")
  state = queued_input.submit(state, "last", true, "third")
  local rejected, was_matched = queued_input.reject(state, "second")
  eq(was_matched, true)
  eq(rejected.entries[2].text, "same\ntext\nlast")
  eq(rejected.entries[2].submission_ids[1], "first")
  eq(rejected.entries[2].submission_ids[2], "third")
  eq(rejected.queued_entry_id, state.queued_entry_id)
  eq(rejected.sent_entry_id, state.sent_entry_id)
  eq(rejected.sent_submission_ids, state.sent_submission_ids)
  eq(rejected.awaiting_answer, true)
  eq(rejected.turn_started_at, 0)
  eq(#state.entries[2].submission_ids, 3, "rejection leaves the previous state unchanged")
  eq(select(1, queued_input.reject(rejected, "second")), rejected, "duplicate rejection is inert")
  local reconciled_first = select(1, queued_input.reconcile_echo(rejected, { "first" }, "canonical", "turn", "same\ntext"))
  local settled = select(1, queued_input.reject(reconciled_first, "third"))
  eq(settled.queued_entry_id, nil)
  eq(settled.entries[2].message_id, "canonical")
  eq(select(1, queued_input.reject(settled, "first")), settled, "canonical row cannot be rejected")
end
