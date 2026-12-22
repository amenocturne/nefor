-- Selection laws for the cross-provider model switch. One primitive serves the
-- picker and every `/model` argument form; acknowledgements are correlated
-- against the pending pair so a stale ack can never move the surface.
local selection = require("frontend.chat.model_selection")

local function eq(actual, expected, message)
  if actual ~= expected then
    error((message or "values differ") .. ": expected " .. tostring(expected)
      .. ", got " .. tostring(actual), 2)
  end
end

local function assert_true(value, message)
  if not value then error("assertion failed: " .. (message or "expected truthy"), 2) end
end

local known = { providers = {} }
for name, status in pairs({ chatgpt = "connected", openrouter = "connected", ollama = "login_required" }) do
  known = selection.update_provider(known, name, { status = status })
end
known = selection.listed(known, { provider = "chatgpt", models = { "gpt-5", "shared-model" } })
known = selection.listed(known, { provider = "openrouter",
  models = { "shared-model", "anthropic/claude-sonnet-4.5" },
  context_windows = { ["anthropic/claude-sonnet-4.5"] = 200000 },
  model_capabilities = { ["anthropic/claude-sonnet-4.5"] = { reasoning = { default = "medium" } } } })
local providers = known.providers
eq(providers.openrouter.models[1], "anthropic/claude-sonnet-4.5", "a listing is kept sorted")

eq(selection.resolve("", providers).kind, "browse",
  "/model with no arguments browses catalogs")
eq(selection.resolve("   ", providers).kind, "browse",
  "whitespace-only arguments still browse")

local qualified = selection.resolve("openrouter anthropic/claude-sonnet-4.5", providers)
eq(qualified.kind, "select", "a qualified pair selects directly")
eq(qualified.provider, "openrouter", "qualified provider is the leading token")
eq(qualified.model, "anthropic/claude-sonnet-4.5", "a model id keeps its slashes")

local unlisted = selection.resolve("chatgpt gpt-6-preview", providers)
eq(unlisted.kind, "select", "an explicit pair does not require catalog membership")
eq(unlisted.model, "gpt-6-preview", "explicit qualification is the user's own authority")

local bare = selection.resolve("anthropic/claude-sonnet-4.5", providers)
eq(bare.kind, "select", "a bare model unique across catalogs resolves")
eq(bare.provider, "openrouter", "bare resolution names the only catalog offering it")

local ambiguous = selection.resolve("shared-model", providers)
eq(ambiguous.kind, "ambiguous", "a bare model in two catalogs is rejected as ambiguous")
eq(#ambiguous.providers, 2, "ambiguity names every candidate provider")
local guidance = selection.ambiguous_message(ambiguous)
assert_true(guidance:find("/model chatgpt shared-model", 1, true) ~= nil,
  "ambiguity guidance offers a runnable qualified command")
assert_true(guidance:find("/model openrouter shared-model", 1, true) ~= nil,
  "ambiguity guidance offers every runnable qualified command")

local repeated = selection.listed({ providers = {} }, { provider = "only", models = { "m", "m" } })
eq(selection.resolve("m", repeated.providers).kind, "select",
  "one provider listing a model twice is still one provider")

local unresolved = selection.resolve("no-such-model", providers)
eq(unresolved.kind, "unresolved", "an unknown bare model is not guessed onto a provider")
assert_true(selection.unresolved_message(unresolved):find("/model <provider> no-such-model", 1, true) ~= nil,
  "unresolved guidance names the qualified form")


local base = {
  providers = providers,
  provider = "chatgpt", model = "gpt-5",
  reasoning_effort = "high", max_tokens = 400000, max_context_tokens = 800000,
  current_context_tokens = 1234,
}

local requested, effects = selection.request(base, "openrouter", "anthropic/claude-sonnet-4.5")
eq(#effects, 1, "a selection emits exactly one request")
eq(effects[1].body.kind, "chat.model.set", "the request is the public model-set event")
eq(effects[1].body.provider, "openrouter", "the request names the owning provider")
eq(requested.provider, "chatgpt", "the surface does not adopt an unacknowledged pair")
eq(requested.model, "gpt-5", "the surface does not adopt an unacknowledged model")
eq(requested.pending_model_selection.model, "anthropic/claude-sonnet-4.5",
  "the pending pair is recorded for correlation")

-- A stale ack: right provider, superseded model.
local stale = selection.acknowledge(requested,
  { provider = "openrouter", model = "some-older-model" })
eq(stale.model, "gpt-5", "an ack for another model does not move the surface")
eq(stale.pending_model_selection.model, "anthropic/claude-sonnet-4.5",
  "a stale ack leaves the pending selection outstanding")

-- An ack from an unrelated provider is equally stale.
local foreign = selection.acknowledge(requested,
  { provider = "ollama", model = "anthropic/claude-sonnet-4.5" })
eq(foreign.provider, "chatgpt", "an ack from a provider that owns no pending pair is ignored")

local adopted = selection.acknowledge(requested,
  { provider = "openrouter", model = "anthropic/claude-sonnet-4.5" })
eq(adopted.provider, "openrouter", "the acknowledged provider becomes active")
eq(adopted.model, "anthropic/claude-sonnet-4.5", "the acknowledged model becomes active")
eq(adopted.reasoning_effort, "medium", "the new pair's reasoning default replaces the old effort")
eq(adopted.max_tokens, 200000, "the new pair's context window replaces the old one")
eq(adopted.current_context_tokens, nil, "measured usage of the previous pair is cleared")
eq(adopted.pending_model_selection, nil, "an adopted selection is no longer pending")

-- Adoption happens on the ack, before any turn completes: nothing about the
-- surface's turn state is consulted or required.
eq(adopted.pending, nil, "adoption does not wait on turn completion")

-- Unknown reasoning default and context window clear rather than inherit.
local plain = selection.acknowledge(
  select(1, selection.request(base, "openrouter", "some-model")),
  { provider = "openrouter", model = "some-model" })
eq(plain.reasoning_effort, nil, "an unknown pair does not inherit the previous effort")
eq(plain.max_tokens, nil, "an unknown pair does not inherit the previous context window")


local rolled_back, did_roll = selection.reject(requested,
  { provider = "openrouter", model = "anthropic/claude-sonnet-4.5", error = "no" })
eq(did_roll, true, "a correlated rejection rolls the selection back")
eq(rolled_back.provider, "chatgpt", "rollback restores the previous provider")
eq(rolled_back.model, "gpt-5", "rollback restores the previous model")
eq(rolled_back.reasoning_effort, "high", "rollback restores the previous reasoning effort")
eq(rolled_back.max_context_tokens, 800000, "rollback restores advertised max")
eq(rolled_back.max_tokens, 400000, "rollback restores the previous context window")
eq(rolled_back.current_context_tokens, 1234, "rollback restores measured context usage")
eq(rolled_back.pending_model_selection, nil, "rollback clears the pending selection")

local uncorrelated, no_roll = selection.reject(requested,
  { provider = "chatgpt", model = "gpt-5" })
eq(no_roll, false, "a rejection for another pair changes nothing")
eq(uncorrelated.pending_model_selection.provider, "openrouter",
  "an uncorrelated rejection leaves the pending selection intact")

local dropped = select(1, selection.provider_unavailable(requested, "openrouter", "login_required"))
eq(dropped.provider, "chatgpt", "losing the pending provider rolls the selection back")
eq(dropped.pending_model_selection, nil, "losing the pending provider clears the pending record")
eq(select(1, selection.provider_unavailable(requested, "openrouter", "connected"))
  .pending_model_selection.provider, "openrouter",
  "a still-connected provider keeps the selection pending")
eq(select(1, selection.provider_unavailable(requested, "chatgpt", "error"))
  .pending_model_selection.provider, "openrouter",
  "an unrelated provider's status does not touch the pending selection")


local hello = selection.acknowledge(base, { provider = "chatgpt", model = "gpt-5-mini" })
eq(hello.model, "gpt-5-mini", "an unsolicited ack from the active provider still applies")
local intruder = selection.acknowledge(base, { provider = "openrouter", model = "x" })
eq(intruder.model, "gpt-5",
  "an unsolicited ack from a non-active provider cannot take the surface over")

local opening = { session_id = "resumed", completed_resume_id = "resume-1" }
for k, v in pairs(base) do opening[k] = v end
local restored = selection.acknowledge(opening, { provider = "openrouter", model = "saved-model",
  reasoning_effort = "medium", selection_origin = "session_history", session_id = "resumed", resume_id = "resume-1", _event_source = "engine" })
eq(restored.provider, "openrouter", "canonical resume can restore a non-default provider")
eq(restored.model, "saved-model")
eq(restored.reasoning_effort, "medium")
eq(selection.acknowledge(restored, { provider = "openrouter", model = "boot-model", selection_origin = "provider_boot" }).model,
  "saved-model", "late provider hello is not a new selection")
eq(selection.acknowledge(opening, { provider = "openrouter", model = "not-saved", selection_origin = "session_history",
  session_id = "resumed", resume_id = "resume-1", _event_source = "openrouter" }).model, "gpt-5", "providers cannot impersonate history")
eq(selection.acknowledge(opening, { provider = "openrouter", model = "not-saved", selection_origin = "session_history",
  session_id = "different", resume_id = "resume-1", _event_source = "engine" }).model, "gpt-5", "old session selection is inert")
local choose = select(1, selection.request(restored, "openrouter", "new-model"))
eq(selection.acknowledge(choose, { provider = "openrouter", model = "new-model", selection_origin = "provider_boot" }).model,
  "saved-model", "hello cannot acknowledge a pending user pick")
eq(selection.acknowledge(choose, { provider = "openrouter", model = "new-model" }).model,
  "new-model", "a real matching acknowledgment still applies")

local history_ack = { provider = "openrouter", model = "saved-model", reasoning_effort = "high", selection_origin = "session_history",
  session_id = "resumed", resume_id = "resume-1", _event_source = "engine" }
local boot_ack = { provider = "openrouter", model = "boot-model", selection_origin = "provider_boot" }
local user_ack = { provider = "openrouter", model = "new-model" }
eq(selection.acknowledge(choose, history_ack), choose, "history cannot settle a pending pick")
local accepted = selection.acknowledge(choose, user_ack)
eq(selection.acknowledge(accepted, history_ack), accepted, "stale same-session history cannot undo an accepted pick")
eq(selection.acknowledge(accepted, { provider = "openrouter", model = "old-model" }), accepted,
  "an unsolicited old choice cannot undo an accepted pick")
local failed = selection.reject(choose, user_ack)
eq(failed.model, "saved-model", "a failed pick leaves the restored pair active")
local rejected_first = selection.reject(selection.request(opening, "openrouter", "new-model"), user_ack)
eq(selection.acknowledge(rejected_first, history_ack).model, "saved-model",
  "failure before any accepted pick does not preempt history")
local retry = select(1, selection.request(accepted, "openrouter", "another-model"))
local failed_retry = selection.reject(retry, { provider = "openrouter", model = "another-model" })
eq(selection.acknowledge(failed_retry, history_ack), failed_retry,
  "failure does not release an earlier accepted choice")
local picked_without_history = selection.acknowledge(selection.request(opening, "openrouter", "new-model"),
  user_ack)
eq(selection.acknowledge(picked_without_history, boot_ack), picked_without_history,
  "a confirmed pick is protected from boot even without an earlier restore")

-- Run the real lifecycle handlers, reopening the same session rather than
-- using a different session ID to bypass the stale-history check.
local controller = require("frontend.chat.controller")
tui = { now_ms = function() return 0 end }
local reduce = controller.build()
local handlers = setmetatable({}, { __index = function(_, kind)
  return function(msg, state)
    msg.kind = kind
    return reduce(msg, state)
  end
end })
local protocol = require("nefor.session_protocol")
local start = { session_id = "resumed", producer_id = "recorder-1", resume_id = "resume-1", from_resume = true }
local active_opening = handlers[protocol.session_start.kind](start, controller.initial_state())
local function completed(opening_env, state)
  return handlers[protocol.resume_ended.kind](opening_env, state)
end
active_opening = completed(start, active_opening)
local still_open = selection.acknowledge(selection.request(active_opening, "openrouter", "new-model"), user_ack)
local next_opening = { session_id = "resumed", producer_id = "recorder-2", resume_id = "resume-2", from_resume = true }
eq(handlers[protocol.session_start.kind](next_opening, still_open), still_open,
  "a start rejected by lifecycle does not release the explicit choice")
local pending_at_close = selection.request(still_open, "openrouter", "never-acknowledged")
local closed = handlers[protocol.session_end.kind](start, pending_at_close)
local loading = handlers[protocol.session_start.kind](next_opening, closed)
local reopened = completed(next_opening, loading)
eq(reopened.pending_model_selection, nil, "a pending pick does not cross an accepted opening")
local next_ack = { provider = "openrouter", model = "saved-model", reasoning_effort = "high",
  selection_origin = "session_history", session_id = "resumed", resume_id = "resume-2", _event_source = "engine" }
local model_ack = handlers[protocol.model_selection_ack.kind]
eq(model_ack(history_ack, reopened), reopened, "an older opening of the same session has no authority")
eq(model_ack(next_ack, loading), loading, "history waits for its opening to complete")
local failed_opening = handlers[protocol.transition_failed.kind]({ operation = "resume", message = "replay failed",
  session_id = "resumed", producer_id = "recorder-2", resume_id = "resume-2" }, loading)
eq(model_ack(next_ack, failed_opening), failed_opening, "a failed opening does not admit history")
local next_restored = model_ack(next_ack, reopened)
eq(next_restored.provider, "openrouter", "later opening restores provider")
eq(next_restored.model, "saved-model", "later opening restores model")
eq(next_restored.reasoning_effort, "high", "later opening restores effort")
local reasoning_ack = handlers[protocol.reasoning_selection_ack.kind]
local live_reasoning = reasoning_ack({ provider = still_open.provider, effort = "low" }, still_open)
eq(live_reasoning.model, still_open.model, "live reasoning does not change the confirmed model")
eq(live_reasoning.reasoning_effort, "low", "explicit model precedence does not block live reasoning")
local model_catalog = handlers["chat.models.listed"]
local function catalog_event(default, context)
  return { provider = "openrouter", models = { "saved-model", "new-model" },
    context_windows = { ["saved-model"] = context },
    model_capabilities = {
      ["saved-model"] = { reasoning = { default = default } },
      ["new-model"] = { reasoning = { default = "medium" } },
    } }
end
next_ack.reasoning_effort = nil
local same_pair_boot = model_ack({ provider = "openrouter", model = "saved-model", reasoning_effort = "high",
  selection_origin = "provider_boot" }, reopened)
local absent = model_ack(next_ack, same_pair_boot)
eq(absent.reasoning_effort, nil, "history clears same-pair boot effort even without a catalog")
local listed = model_catalog(catalog_event("low", 100000), same_pair_boot)
local restored_with_catalog = model_ack(next_ack, listed)
eq(restored_with_catalog.reasoning_effort, nil, "loaded catalog cannot fill absent recorded effort")
restored_with_catalog.popup = { variant = "model_picker", query = "", cursor = 1, awaiting = { openrouter = true } }
local refreshed = model_catalog(catalog_event("high", 200000), restored_with_catalog)
eq(refreshed.reasoning_effort, nil, "catalog refresh cannot fill absent recorded effort")
eq(refreshed.max_tokens, 200000, "restored tuple still receives context capacity")
eq(refreshed.providers.openrouter.models[1], "new-model", "catalog still lists available models")
eq(refreshed.popup.awaiting.openrouter, nil, "catalog still settles picker loading")
local changed_effort = reasoning_ack({ provider = "openrouter", effort = "low" }, refreshed)
eq(model_catalog(catalog_event("high", 200000), changed_effort).reasoning_effort, "low",
  "explicit effort still applies and survives a catalog refresh")
local picked = model_ack(user_ack, selection.request(refreshed, "openrouter", "new-model"))
eq(picked.reasoning_effort, "medium", "explicit model selection can adopt its cached default")
eq(model_ack(next_ack, picked), picked, "stale history still cannot undo the explicit model selection")

local ended = handlers[protocol.session_end.kind](next_opening, refreshed)
local fresh = handlers[protocol.session_start.kind]({ session_id = "fresh", producer_id = "recorder-3" }, ended)
eq(model_catalog(catalog_event("high", 200000), fresh).reasoning_effort, "high",
  "a new opening can initialize from catalog defaults again")
eq(model_ack({ provider = "openrouter", model = "saved-model", reasoning_effort = "medium",
  selection_origin = "provider_boot" }, fresh).reasoning_effort, "medium",
  "a fresh opening can accept a provider boot default")


-- The picker scrolls to a row where it is painted. Filter past a provider with
-- no match, so its placeholder and the gap below it move the rows down.
do
  tui = { text = function(spec) return spec end, now_ms = function() return 0 end }
  local picking = {}
  for key, value in pairs(requested) do picking[key] = value end
  picking.popup = { variant = "model_picker", query = "SONNET", cursor = 1, awaiting = {} }
  local lines, rows = require("frontend.chat.popups").model_picker_lines(picking)
  eq(#rows, 1, "filtering keeps the matching model only")
  eq(rows[1].provider, "openrouter")
  eq(lines[rows[1].visual_start].content, "◌ anthropic/claude-sonnet-4.5",
    "a row's position is its painted line, marked while the pick is pending")
  eq(lines[4].content, "  (no matches)", "a provider without a match says so")
  picking.popup.awaiting = { openrouter = true }
  local waiting, none = require("frontend.chat.popups").model_picker_lines(picking)
  eq(#none, 0, "a provider asked again lists nothing until it answers")
  eq(waiting[#waiting].content, "  (loading…)")

  -- Its list fails, say offline: the picker says why and keeps what it knew.
  picking.popup.query, picking.runs = "", {}
  local offline = handlers["chat.models.list_failed"]({ provider = "openrouter", message = "request failed:\n  offline" }, picking)
  local shown, kept = require("frontend.chat.popups").model_picker_lines(offline)
  local first
  for _, row in ipairs(kept) do if row.provider == "openrouter" then first = first or row end end
  eq(shown[first.visual_start - 1].content, "  couldn't load the list: request failed: offline")
  eq(offline.popup.awaiting.openrouter, nil)
  local again = handlers["chat.models.listed"]({ provider = "openrouter", models = {} }, offline)
  shown = require("frontend.chat.popups").model_picker_lines(again)
  eq(shown[#shown].content, "  (no models)", "the next list replaces the failure")
end

local active = selection.active(requested)
eq(active.provider, "chatgpt", "overlays read the same active provider as the statusline")
eq(active.pending_model, "anthropic/claude-sonnet-4.5",
  "overlays can mark the requested-but-unacknowledged pair")
eq(selection.active(adopted).pending_model, nil,
  "no pair is pending once the selection is adopted")

local same = selection.acknowledge(base, { provider = "chatgpt", model = "gpt-5" })
eq(same.current_context_tokens, 1234, "same pair acknowledgement retains successful measurement")
eq(plain.max_context_tokens, nil, "unknown pair cannot inherit maximum capacity")
print("model_selection_test: all assertions passed")
