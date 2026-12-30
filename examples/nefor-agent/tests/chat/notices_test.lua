-- What others tell the person: errors, notices over the screen, questions about
-- tool calls, retries, compactions and the instruction files the lead read.
local T = dofile(_repo_root .. "/examples/nefor-agent/tests/chat/harness.lua")
local eq = T.eq

do -- an actor of the config can write these by hand, with anything in them, and the screen goes on
  local chat = T.open()
  local failure = { code = "no_space", message = "disk full" }
  chat.sends("go")
  chat.hears { kind = "chat.error.append", title = "Backup", message = failure }
  eq({ chat.lines()[2], chat.busy() }, { "error: Backup: no_space: disk full", true })
  local for_chat = require("frontend.routes").live_routes({}, "tool-gate")
  chat.hears(for_chat { kind = "tool-gate.advertise_error", decoded = { from = "tool-gate" },
    body = { source = "own-tools", message = "Invalid display for echo" } })
  eq({ chat.lines()[3], chat.busy() }, { "error: Tool advertisement rejected: own-tools: Invalid display for echo", true })
  chat.hears { kind = "chat.error.append" }
  eq(chat.busy(), true, "only a turn says that it has ended")
  chat.hears { kind = "chat.toast", text = failure }
  chat.wait(500)
  chat.shows("no_space: disk full")
  chat.wait(1500)
  for level, shown in pairs { warn = "warning", loud = "info", error = "error" } do
    chat.hears { kind = "chat.popup", level = level, message = failure }
    eq(chat.state.popup.title, shown)
    chat.press("enter")
  end
  for _, body in ipairs { { kind = "chat.popup" }, { kind = "chat.toast", level = "loud" }, { kind = "chat.graph_result.append", run_id = "r" },
      { kind = "chat.tool.popup_request", id = "p", tool = "process", args = {} } } do
    chat.hears(body)
    chat.screen()
  end
end

do -- of several notices the first is shown, each for its time
  local chat = T.open()
  chat.hears { kind = "chat.toast", text = "first notice", ttl_ms = 2000 }
  chat.hears { kind = "chat.toast", text = "second notice", ttl_ms = 4000 }
  chat.wait(1000)
  chat.shows("first notice")
  chat.wait(2000)
  chat.shows("second notice")
  assert(not chat.screen():find("first notice", 1, true))
  chat.wait(2000)
  assert(not chat.screen():find("second notice", 1, true))
end

do -- a mistake in how an entry is drawn costs that entry, and is reported once
  local spec = require("frontend.terminal_chat").new { limits = { mentioned_file_bytes = 1, remembered_prompts = 1 } }
  local state = spec.update(spec.initial_state, { kind = "sessions.session_start", session_id = "s" })
  for i, title in ipairs { "before", {}, "after" } do
    state = spec.update(state, { kind = "chat.error.append", title = i == 2 and "replaced below" or title, message = "fine" })
  end
  state.entries:replace(2, { role = "system", kind = "error", title = {}, message = "broken" })
  local reported = {}
  for _ = 1, 2 do
    local screen = assert(nefor.json.encode(spec.view(state, function(reason) reported[#reported + 1] = reason end)))
    for _, part in ipairs { "before", "after", "couldn't draw this entry: " } do assert(screen:find(part, 1, true), part) end
  end
  eq(#reported, 1)
  assert(reported[1]:find("entries.lua", 1, true))
end

do -- the tool gate asks about one call after the other
  local chat = T.open()
  for i, id in ipairs { "one", "two", "three", "four" } do
    chat.hears { kind = "chat.tool.popup_request", id = id, tool = "process", args = { command = id }, reason = i == 1 and "deletes files" or nil }
  end
  chat.shows("process")
  chat.shows("deletes files")
  local function decided(...)
    local kinds = chat.press(...)
    return { #kinds, chat.published[1].kind, chat.published[1].id, chat.published[1].decision }
  end
  eq(decided("a"), { 1, "tool.permission_response", "one", "approve" })
  chat.hears { kind = "chat.tool.permission_closed", id = "three" }
  eq(decided("d"), { 1, "tool.permission_response", "two", "deny" })
  eq(chat.state.popup.id, "four")
  chat.hears { kind = "chat.tool.permission_closed", id = "four" }
  eq(chat.state.popup, nil)
end

do -- while somebody types, a question waits for a pause. Then it has the keys
  local chat = T.open()
  local function asks(id) chat.hears { kind = "chat.tool.popup_request", id = id, tool = "process", args = {} } end
  chat.types("and")
  asks("one")
  asks("two")
  asks("gone")
  chat.wait(900)
  chat.types("and a")
  chat.wait(900)
  eq({ chat.state.popup, chat.widget("input").focused }, { nil, true })
  chat.hears { kind = "chat.tool.permission_closed", id = "gone" }
  eq(chat.sends("and a word"), { "chat.input.submit" }, "Enter sends the text")
  chat.wait(999)
  chat.types("a draft")
  chat.wait(1000)
  eq(chat.state.popup.id, "one")
  chat.shows("A / Enter permit · D / Esc deny")
  eq(chat.widget("input").focused, false)

  -- The terminal sends this one when it doesn't know of the popup yet.
  chat.types("a draft a")
  eq(chat.press("enter"), { "tool.permission_response" })
  eq({ chat.published[1].id, chat.published[1].decision }, { "one", "approve" })
  eq(chat.press("escape"), { "tool.permission_response" })
  eq({ chat.published[1].id, chat.published[1].decision }, { "two", "deny" })
  -- And this one when it doesn't know yet that the popup is gone.
  chat.press("b")
  eq({ chat.state.popup, chat.state.input_value, chat.widget("input").focused }, { nil, "a draft ab", true })

  chat.wait(1000)
  asks("three")
  eq(chat.state.popup.id, "three", "nobody types")
end

do -- a question stays until it is answered or withdrawn. What opens meanwhile is shown after it
  local chat = T.open()
  local function asks(id) chat.hears { kind = "chat.tool.popup_request", id = id, tool = "process", args = {} } end
  local function says(message) chat.hears { kind = "chat.popup", message = message } end
  asks("one")
  says("disk full")
  chat.press("?")
  chat.sends("/raw")
  asks("two")
  eq(chat.state.popup.id, "one")
  chat.press("a")
  eq(chat.state.popup.id, "two")
  chat.hears { kind = "chat.tool.permission_closed", id = "two" }
  chat.shows("disk full")
  chat.press("escape")
  chat.shows("Usage: /raw <number>")
  chat.press("escape")
  eq(chat.state.popup, nil)
end

do -- a retry says so until its turn or its compaction is over
  local chat = T.open()
  local lead = chat.lead()
  local function toasts()
    local shown = {}
    for i, toast in ipairs(chat.state.toasts) do shown[i] = toast.text end
    return shown
  end
  chat.hears { kind = "chat.toast", id = "other", text = "unrelated", ttl_ms = 60000 }
  for _, how in ipairs { "Final", "Cancelled" } do
    lead.starts()
    lead.hears("go")
    lead.retries { message = "HTTP 502", delay_ms = 30000 }
    lead.retries { message = "HTTP 503 Service Unavailable", delay_ms = 30000 }
    eq(toasts(), { "unrelated", "Retrying in 30 s: HTTP 503 Service Unavailable" })
    lead.ends(how)
    eq(toasts(), { "unrelated" })
  end
  -- The model of another agent waits too.
  chat.agent("worker", "subagent").retries { message = "HTTP 503", delay_ms = 1000 }
  eq(toasts()[2], "Retrying in 1 s: HTTP 503")
  chat.wait(2500)
  for _, how in ipairs { "compacted", "failed" } do
    lead.compacts(how)
    chat.hears { kind = "chat.toast", id = how, text = "Compaction retries in 4 s", ttl_ms = 60000 }
    lead.compaction_ends(how, how, "no")
    eq(toasts(), { "unrelated" })
  end
end

do -- a compaction shows from its beginning. An ended nefor leaves it interrupted
  local chat = T.open()
  local lead = chat.lead()
  lead.starts()
  lead.hears("hello")
  lead.answers("hi")
  lead.ends()
  eq(chat.sends("/compact"), { "chat.compaction.request" })
  lead.compacts("one")
  eq(chat.lines(), { "> hello", "hi", "compaction pending" })
  chat.shows("manual · p/m")
  eq(T.reopen(chat.rows).lines(), { "> hello", "hi", "compaction interrupted" })
  lead.compaction_ends("one", "failed", "the service is away")
  eq(chat.lines()[3], "compaction failed")
  chat.shows("context compaction failed · manual · p/m")
  assert(chat.state.entries.list[3].summary:find("the service is away", 1, true))
  lead.starts()
  lead.compacts("two")
  chat.shows("automatic · p/m")
  chat.reads("mag-compact", { kind = "conversation.provider.cancel", conversation_id = "lead", request_id = "two" })
  eq(chat.lines()[4], "compaction interrupted")
end

do -- the instruction files the lead read, each once, also in a session that is opened again
  local chat = T.open()
  local lead = chat.lead()
  local function read(where, notice_id, principal)
    local body = { kind = "chat.instruction.notice", notice_id = notice_id, path = "/repo/" .. notice_id, dir = "/repo", text = "text of " .. notice_id,
      invocation = { session_id = "s", run_id = principal, run_scope = principal, principal = principal, actor_id = "a", capability_id = principal .. "/x" } }
    where.saves(body, "tool-gate")
    where.hears(body)
  end
  chat.saves_a_new_opening()
  for _, principal in ipairs { "lead", "subagent" } do
    chat.saves({ kind = "mag.run_started", session_id = "s", run_id = principal, scope = principal, principal = principal }, "mag")
  end
  lead.starts()
  lead.hears("hello")
  read(chat, "nested/AGENTS.md", "subagent")
  read(chat, "AGENTS.md", "lead")
  read(chat, "AGENTS.md", "lead")
  local shown = { "> hello", "read /repo/AGENTS.md: text of AGENTS.md" }
  eq(chat.lines(), shown)
  local reopened = T.reopen(chat.rows)
  eq(reopened.lines(), shown)
  read(reopened, "AGENTS.md", "lead")
  read(reopened, "docs/AGENTS.md", "lead")
  eq(#reopened.lines(), 3)
end

do -- a toast is as wide as its text on the screen, however many bytes that takes
  local chat = T.open()
  chat.hears { kind = "chat.toast", id = "t", text = "ждёт 🔥", level = "info", ttl_ms = 5000 }
  chat.wait(1000)
  local border, text = table.unpack(chat.widget("toast-box").children)
  eq({ border.child.content, text.child.content }, { "╭" .. ("─"):rep(14), "│ ждёт 🔥      " })
end
