-- Choosing a model: what /model asks for, what waits for the end of a turn, and what of the
-- model the status line shows.
local T = dofile(_repo_root .. "/examples/nefor-agent/tests/chat/harness.lua")
local eq = T.eq

local function shown(chat)
  local state = chat.state
  return { state.provider, state.model, state.reasoning_effort or false, state.max_tokens or false,
    state.max_context_tokens or false, state.current_context_tokens or false }
end

-- What the providers can do. `m` of `p` is in use.
local function listed(chat)
  for _, provider in ipairs { "p", "q" } do
    chat.hears { kind = "chat.auth.status", provider = provider, state = "connected" }
  end
  chat.hears { kind = "chat.models.listed", provider = "p", models = { "shared", "m" },
    context_windows = { m = 1000 }, max_context_windows = { m = 2000 },
    model_capabilities = { m = { reasoning = { default = "high" } } } }
  chat.hears { kind = "chat.models.listed", provider = "q", models = { "shared", "org/large", "org/large" },
    context_windows = { ["org/large"] = 5000, shared = 300 },
    model_capabilities = { ["org/large"] = { reasoning = { default = "medium" } } } }
end

local function open()
  local chat = T.open()
  local lead = chat.lead()
  listed(chat)
  return chat, lead
end

local function answered(lead, tokens)
  lead.starts()
  lead.hears("question")
  lead.answers("answer", nil, { latest_response_usage = { kind = "completed_response", total_tokens = tokens } })
  lead.ends()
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
  chat.press("backspace")
  assert(not chat.screen():find("search: Larg", 1, true))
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
  local lines = chat.widget("popup_model_picker").child.child.children
  eq(lines[row.start].content, "  org/small")
end

-- === The model in use ===

do -- asking is not choosing: the lead says which one it has, and then all that belongs to it changes
  local chat, lead = open()
  answered(lead, 700)
  eq(shown(chat), { "p", "m", "high", 1000, 2000, 700 })
  chat.sends("/model q org/large")
  chat.hears { kind = "chat.model.set_failed", provider = "q", model = "org/older" }
  eq(chat.state.popup, nil, "an answer to another request")
  eq(shown(chat), { "p", "m", "high", 1000, 2000, 700 })
  chat.uses("q", "org/large")
  eq(shown(chat), { "q", "org/large", "medium", 5000, false, false })
  answered(lead, 900)
  chat.uses("q", "org/large", "medium")
  eq(chat.state.current_context_tokens, 900)
  chat.uses("q", "shared")
  eq(shown(chat), { "q", "shared", false, 300, false, false }, "also when both are of one provider")
  chat.uses("q", "unlisted")
  eq(shown(chat), { "q", "unlisted", false, false, false, false }, "nothing is taken over from the last one")
end

do -- during a turn what was chosen waits, and is shown above the input until the lead has it
  local chat, lead = open()
  local function waits(for_what)
    local shows = chat.screen():match("After this turn: ([^\n]*)")
    eq(shows, for_what)
  end
  lead.starts()
  lead.hears("question")
  waits(nil)
  chat.sends("/model q shared")
  chat.sends("/model q org/large")
  waits("/model q org/large")
  chat.sends("/effort low")
  eq(chat.published[1].provider, "q")
  eq(chat.sends("/compact"), { "chat.compaction.request" })
  chat.sends("/compact")
  chat.sends("a prompt")
  waits("/model q org/large, /effort low, /compact")
  eq(shown(chat), { "p", "m", "high", 1000, 2000, false })
  -- Esc sends the prompt into the turn, and nothing else.
  chat.press("escape")
  eq(chat.wait(600), { "chat.steer" })
  waits("/model q org/large, /effort low, /compact")
  -- The model that is in use can be chosen again.
  chat.sends("/model p m")
  waits("/compact")
  chat.sends("/model q org/large")

  lead.answers("answer")
  lead.ends()
  chat.uses("q", "org/large", "low")
  lead.compacts("by the user")
  eq(shown(chat), { "q", "org/large", "low", 5000, false, false })
  waits(nil)
  chat.shows("manual · p/m")
end

do -- the provider refuses it, or is logged out: the one before stays, and nothing waits
  for _, how in ipairs { "refused", "logged out" } do
    local chat, lead = open()
    answered(lead, 700)
    lead.starts()
    chat.sends("/model q org/large")
    chat.hears { kind = "chat.auth.status", provider = "p", state = "login_required" }
    chat.hears { kind = "chat.auth.status", provider = "q", state = "login_in_progress" }
    chat.shows("After this turn: /model q org/large")
    if how == "refused" then
      chat.hears { kind = "chat.model.set_failed", provider = "q", model = "org/large", error = "not in your plan" }
      chat.shows("not in your plan")
    else
      chat.hears { kind = "chat.auth.status", provider = "q", state = "login_required" }
    end
    assert(not chat.screen():find("After this turn", 1, true))
    eq(shown(chat), { "p", "m", "high", 1000, 2000, 700 }, how)
  end
end

do -- a session that is opened again had a model. Without an effort then, none is made up
  local saved = T.open()
  local lead = saved.lead()
  saved.uses("q", "org/large")
  answered(lead, 900)
  local chat = T.reopen(saved.rows)
  listed(chat)
  eq(shown(chat), { "q", "org/large", false, 5000, false, 900 })
  chat.uses("q", "org/large")
  eq(shown(chat), { "q", "org/large", false, 5000, false, 900 })
  chat.uses("p", "m")
  eq(chat.state.reasoning_effort, "high", "one that is chosen now has its default")
end

do -- the effort
  local chat = open()
  eq(chat.sends("/effort low"), { "chat.reasoning.set" })
  eq({ chat.published[1].effort, chat.published[1].provider }, { "low", "p" })
  chat.uses("p", "m", "low")
  chat.shows("m · low")
  eq(chat.sends("/effort silly"), {})
  chat.shows("There is no effort `silly`")
  chat.shows("none|low|medium|high|xhigh")
  chat.press("escape")
  chat.sends("/effort none")
  chat.uses("p", "m", "none")
  chat.shows("m · none")
  chat.hears { kind = "chat.models.listed", provider = "p", models = { "m" }, context_windows = { m = 1500 },
    model_capabilities = { m = { reasoning = { default = "high" } } } }
  eq(shown(chat), { "p", "m", "none", 1500, false, false }, "a new list doesn't change it")
end
