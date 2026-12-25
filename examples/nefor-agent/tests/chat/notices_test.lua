-- What others tell the person: errors, notices over the screen, questions about
-- tool calls, retries, compactions and the instruction files the lead read.
local T = dofile(_repo_root .. "/examples/nefor-agent/tests/chat/harness.lua")
local eq = T.eq

do -- an actor of the config can write these by hand, with anything in them, and the screen goes on
  local chat = T.open()
  local failure = { code = "no_space", message = "disk full" }
  chat.sends("go")
  chat.hears { kind = "chat.error.append", title = "Backup", message = failure, non_terminal = true }
  eq({ chat.lines()[2], chat.busy() }, { "error: Backup: no_space: disk full", true })
  local for_chat = require("frontend.routes").live_routes({}, "tool-gate")
  chat.hears(for_chat { kind = "tool-gate.advertise_error", decoded = { from = "tool-gate" },
    body = { source = "own-tools", message = "Invalid display for echo" } })
  eq({ chat.lines()[3], chat.busy() }, { "error: Tool advertisement rejected: own-tools: Invalid display for echo", true })
  chat.hears { kind = "chat.error.append" }
  eq(chat.busy(), false, "an error ends the turn, unless it says otherwise")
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
    local screen = nefor.json.encode(spec.view(state, function(reason) reported[#reported + 1] = reason end))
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

do -- a retry says so until its turn or its compaction is over
  local chat = T.open()
  local lead = chat.lead()
  local function toasts()
    local shown = {}
    for i, toast in ipairs(chat.state.toasts) do shown[i] = toast.text end
    return shown
  end
  chat.hears { kind = "chat.toast", id = "other", text = "unrelated", ttl_ms = 60000 }
  for _, ending in ipairs { "turn_completed", "turn_interrupted" } do
    chat.hears { kind = "chat.toast", id = "request", text = "the provider's own report", ttl_ms = 60000 }
    local turn = require("libs.conversation-facts").new { conversation_id = "lead", turn_id = ending, provenance = { run_id = "run" },
      emit = function(fact) lead.add(fact.kind, fact) end }
    turn:start_turn()
    turn:retry("HTTP 503 Service Unavailable", { request_id = "request", delay_ms = 30000 })
    eq(toasts(), { "unrelated", "Retrying in 30 s: HTTP 503 Service Unavailable" })
    lead.add(ending, { turn_id = ending, run_id = "run" })
    eq(toasts(), { "unrelated" })
  end
  lead.message("m", "user", "hello")
  for _, ending in ipairs { "context_compaction_completed", "context_compaction_failed" } do
    local request = lead.compact(ending, 1)
    chat.hears { kind = "chat.toast", id = ending, text = "Compaction retries in 4 s", ttl_ms = 60000 }
    lead.add(ending, ending:find("completed") and lead.compacted(request) or lead.failed(request))
    eq(toasts(), { "unrelated" })
  end
end

do -- /compact shows at once. The lead's loop may refuse it, and then says which one
  local chat = T.open()
  local lead = chat.lead()
  local ids = {}
  for i = 1, 2 do
    eq(chat.sends("/compact"), { "chat.compaction.request" })
    ids[i] = chat.published[1].submission_id
  end
  eq(chat.lines(), { "compaction pending", "compaction pending" })
  chat.hears { kind = "chat.compaction.failed", submission_id = "another", message = "no" }
  chat.hears { kind = "chat.compaction.failed", submission_id = ids[2], message = "already in progress" }
  eq(chat.lines(), { "compaction pending", "compaction failed" })
  eq(chat.state.entries.list[2].display_summary, "already in progress")
  lead.message("m", "user", "hello")
  local request = lead.compact("request", 1)
  eq(chat.lines(), { "compaction pending", "compaction failed", "> hello" })
  -- A session that ends now says later that it was interrupted.
  local reopened = T.reopen(chat.rows)
  eq(reopened.lines(), { "> hello", "compaction pending" })
  lead.add("context_compaction_failed", lead.failed(request))
  eq(chat.lines()[1], "compaction interrupted")
  chat.shows("context compaction interrupted · manual · p/m")
  assert(chat.state.entries.list[1].display_summary:find("cancelled", 1, true))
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
  chat.saves({ kind = "sessions.session_start", session_id = "s", producer_id = "p" }, "sessions")
  for _, principal in ipairs { "lead", "subagent" } do
    chat.saves({ kind = "mag.run_started", session_id = "s", run_id = principal, scope = principal, principal = principal }, "mag")
  end
  lead.message("m", "user", "hello")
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
