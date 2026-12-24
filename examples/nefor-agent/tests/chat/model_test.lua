-- Choosing a model: what /model asks for, whose word counts, and what of the
-- model the status line shows.
local T = dofile(_repo_root .. "/examples/nefor-agent/tests/chat/harness.lua")
local eq = T.eq

-- Asking is not choosing: the provider has to accept.
local function accepted(chat, provider, model)
  chat.sends("/model " .. provider .. " " .. model)
  chat.hears({ kind = "chat.model.set_ack", provider = provider, model = model }, provider)
end

local function shown(chat)
  local state = chat.state
  return { state.provider, state.model, state.reasoning_effort or false, state.max_tokens or false,
    state.max_context_tokens or false, state.current_context_tokens or false }
end

-- The chat of a new session with model `m` of provider `p`; `q` has others.
local function open()
  local chat = T.open()
  local lead = chat.lead()
  for _, provider in ipairs { "p", "q" } do
    chat.hears({ kind = "chat.auth.status", provider = provider, status = "connected" }, provider)
  end
  chat.hears({ kind = "chat.models.listed", provider = "p", models = { "shared", "m" },
    context_windows = { m = 1000 }, max_context_windows = { m = 2000 },
    model_capabilities = { m = { reasoning = { default = "high" } } } }, "p")
  chat.hears({ kind = "chat.models.listed", provider = "q", models = { "shared", "org/large", "org/large" },
    context_windows = { ["org/large"] = 5000, shared = 300 },
    model_capabilities = { ["org/large"] = { reasoning = { default = "medium" } } } }, "q")
  return chat, lead
end

local function answered(lead, provider, model, tokens)
  lead.add("response_usage_recorded", { request_id = "r" .. tokens, provider = provider, model = model,
    latest_response_usage = { kind = "completed_response", total_tokens = tokens } })
end

-- The lead's loop changes the model a little later.
local function used(lead, provider, model)
  lead.add("provenance_updated", { provenance = { provider = provider, model = model } })
end

-- === By name ===

do -- with the provider, or without it when only one offers the model
  local chat = open()
  for line, asked in pairs {
    ["/model q org/large"] = { "q", "org/large" }, ["/model org/large"] = { "q", "org/large" },
    ["/model p not-in-the-list"] = { "p", "not-in-the-list" },
  } do
    eq(chat.sends(line), { "chat.model.set" }, line)
    eq({ chat.published[1].provider, chat.published[1].model }, asked)
  end
  eq(chat.sends("/model shared"), {})
  chat.shows("/model p shared\n  /model q shared")
  chat.press("escape")
  eq(chat.sends("/model nobody-has-it"), {})
  chat.shows("Searched: p, q")
  chat.shows("/model <provider> nobody-has-it")
end

-- === From the list ===

do -- the providers are asked again, and typing looks through the models
  local chat = open()
  eq(chat.sends("/model"), { "chat.model.list_requested", "chat.model.list_requested" })
  chat.shows("(loading…)")
  eq(chat.press("enter"), {}, "an old list is not shown")
  chat.hears { kind = "chat.models.listed", provider = "q", models = { "org/small", "org/large" } }
  chat.hears { kind = "chat.models.list_failed", provider = "p", message = "request failed:\n  offline" }
  chat.shows("couldn't load the list: request failed: offline")
  chat.shows("● m")
  for _, key in ipairs { "L", "a", "r", "g" } do chat.press(key) end
  chat.shows("search: Larg")
  chat.shows("(no matches)")
  eq(chat.press("enter"), { "chat.model.set" })
  eq(chat.published[1].model, "org/large")

  chat.sends("/model")
  chat.hears { kind = "chat.models.listed", provider = "p", models = {} }
  chat.hears { kind = "chat.models.listed", provider = "q", models = { "org/small", "org/large" } }
  chat.shows("(no models)")
  chat.shows("◌ org/large")
  assert(not chat.screen():find("offline", 1, true))
  -- The row under the cursor is kept in sight, where it is drawn.
  chat.press("down")
  local row = chat.commands[1]
  local picker = require("frontend.chat.popups")
  _G.tui = { text = function(value) return value end, now_ms = function() return 0 end }
  local lines, rows = picker.model_picker_lines(chat.state)
  _G.tui = nil
  eq(lines[row.start].content, "  org/small")
  eq(#rows, 2)
end

-- === The answer of the provider ===

do -- once it accepts, everything that belongs to the model changes at once
  local chat, lead = open()
  answered(lead, "p", "m", 700)
  eq(shown(chat), { "p", "m", "high", 1000, 2000, 700 })
  chat.sends("/model q org/large")
  for _, stale in ipairs { { "q", "org/older" }, { "p", "org/large" }, { "p", "m" } } do
    chat.hears { kind = "chat.model.set_ack", provider = stale[1], model = stale[2] }
    chat.hears { kind = "chat.model.set_failed", provider = stale[1], model = stale[2] }
  end
  eq(shown(chat), { "p", "m", "high", 1000, 2000, 700 }, "an answer to another request")
  chat.hears { kind = "chat.model.set_ack", provider = "q", model = "org/large" }
  eq(shown(chat), { "q", "org/large", "medium", 5000, false, false })
  answered(lead, "p", "m", 800)
  eq(chat.state.current_context_tokens, nil, "an answer that the last model still gave")
  used(lead, "q", "org/large")
  answered(lead, "q", "org/large", 900)
  chat.hears { kind = "chat.model.set_ack", provider = "q", model = "org/large" }
  eq(chat.state.current_context_tokens, 900)
  accepted(chat, "q", "shared")
  answered(lead, "q", "org/large", 950)
  eq(chat.state.current_context_tokens, nil, "also when both are of one provider")
  accepted(chat, "q", "unlisted")
  eq(shown(chat), { "q", "unlisted", false, false, false, false }, "nothing is taken over from the last one")
end

do -- it refuses, or is logged out: the one before stays
  for _, how in ipairs { "refused", "logged out" } do
    local chat, lead = open()
    answered(lead, "p", "m", 700)
    chat.sends("/model q org/large")
    chat.hears { kind = "chat.auth.status", provider = "p", status = "login_required" }
    chat.hears { kind = "chat.auth.status", provider = "q", status = "login_in_progress" }
    if how == "refused" then
      chat.hears { kind = "chat.model.set_failed", provider = "q", model = "org/large", error = "not in your plan" }
      chat.shows("not in your plan")
    else
      chat.hears { kind = "chat.auth.status", provider = "q", status = "login_required" }
    end
    chat.hears { kind = "chat.model.set_ack", provider = "q", model = "org/large" }
    eq(shown(chat), { "p", "m", "high", 1000, 2000, 700 }, how)
  end
end

-- === Others who name a model ===

local SAVED = { kind = "chat.model.set_ack", provider = "q", model = "org/large", selection_origin = "session_history", session_id = "s" }
local function boots(chat, provider, model, effort)
  chat.hears({ kind = "chat.model.set_ack", provider = provider, model = model, reasoning_effort = effort,
    selection_origin = "provider_boot" }, provider)
end

do -- a provider that starts, when nobody has chosen one
  local chat = open()
  boots(chat, "q", "org/large")
  eq(chat.state.model, "m", "it is not the provider in use")
  boots(chat, "p", "its default", "low")
  eq(shown(chat), { "p", "its default", "low", false, false, false })
  accepted(chat, "p", "m")
  boots(chat, "p", "its default")
  eq(chat.state.model, "m")
end

do -- the session that was opened had a model, and counts more than a provider that starts
  local chat, lead = open()
  chat.hears(SAVED, "q")
  eq(chat.state.model, "m", "only the lead's loop knows it")
  chat.hears(SAVED, "agentic-loop")
  eq(shown(chat), { "q", "org/large", false, 5000, false, false }, "it had no effort, so none is made up")
  boots(chat, "q", "its default")
  chat.hears { kind = "chat.models.listed", provider = "q", models = { "org/large" }, context_windows = { ["org/large"] = 6000 },
    model_capabilities = { ["org/large"] = { reasoning = { default = "high" } } } }
  eq(shown(chat), { "q", "org/large", false, 6000, false, false })
  used(lead, "q", "org/large")
  answered(lead, "q", "org/large", 900)
  eq(chat.state.current_context_tokens, 900)
  accepted(chat, "p", "m")
  eq(chat.state.reasoning_effort, "high", "one that is chosen now has its default")
end

do -- what the person chose counts more than the session's
  local chat = open()
  chat.sends("/model p shared")
  chat.hears(SAVED, "agentic-loop")
  eq(chat.state.model, "m")
  chat.hears { kind = "chat.model.set_ack", provider = "p", model = "shared" }
  chat.hears(SAVED, "agentic-loop")
  eq(chat.state.model, "shared")

  chat = open()
  chat.sends("/model p shared")
  chat.hears { kind = "chat.model.set_failed", provider = "p", model = "shared" }
  chat.hears(SAVED, "agentic-loop")
  eq(chat.state.model, "org/large", "also after one was refused")
end

-- === Reasoning effort ===

do
  local chat = open()
  eq(chat.sends("/effort low"), { "chat.reasoning.set" })
  eq({ chat.published[1].effort, chat.published[1].provider }, { "low", "p" })
  chat.hears { kind = "chat.reasoning.set_ack", provider = "p", effort = "low" }
  chat.shows("m · low")
  chat.hears { kind = "chat.models.listed", provider = "p", models = { "m" }, context_windows = { m = 1500 },
    model_capabilities = { m = { reasoning = { default = "high" } } } }
  eq(shown(chat), { "p", "m", "low", 1500, false, false }, "a new list doesn't change it")
end
