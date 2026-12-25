-- What the transcript shows of a conversation: while it happens, after going back in it, and
-- when its session is opened again.
local T = dofile(_repo_root .. "/examples/nefor-agent/tests/chat/harness.lua")
local eq = T.eq
local history = require("libs.conversation-history")
local CUT_OFF = require("nefor.tool_protocol").CUT_OFF

local function result(id, content, fields)
  local message = { role = "tool", tool_call_id = id, tool_name = "read", content = content }
  for name, value in pairs(fields or {}) do message[name] = value end
  return message
end

-- A session with a bit of everything. Its file opens to the same transcript.
do
  local chat = T.open()
  local lead = chat.lead()
  lead.starts()
  lead.hears("read both")
  lead.thinks("why")
  eq(chat.lines(), { "> read both", "[why] ..." })
  lead.says("reading")
  lead.answers("reading", { { "good", "read", { path = "a" } }, { "bad", "write", { path = "b" } } }, { model = "m" })
  eq(chat.entry("good").arguments, { path = "a" })
  lead.asks(result("good", "found"), result("bad", "denied", { failed = true }))
  eq(chat.lines(), { "> read both", "[why] reading -- m", "read: found", "write failed: denied" })
  chat.workflow_ends("early")
  chat.reads("p", { kind = "conversation.provider.event", conversation_id = "lead", request_id = "lead 2", event = "usage",
    usage = { output_tokens = 3 } })
  lead.answers("done", nil, { model = "m2", duration_ms = 42 })
  eq(#chat.lines(), 5, "a workflow's result waits for the end of the turn")
  lead.ends()
  eq({ chat.entry("lead 2").duration_ms, chat.entry("lead 2").output_tokens }, { 42, 3 })

  -- The lead hears how a workflow ended, and that is no prompt.
  lead.starts()
  lead.asks { role = "user", workflow = "early", content = "[mag_run(run_id=early) result]" }
  lead.answers("noted")
  lead.ends()
  lead.compacts("compact")
  lead.compaction_ends("compact", "compacted")
  lead.starts()
  lead.hears("again")
  lead.is_cut_short()
  lead.ends("Cancelled")
  lead.starts()
  lead.hears("and again")
  lead.fails("no quota")
  lead.ends("Failed", "no quota")
  eq(chat.busy(), false)
  local lines = { "> read both", "[why] reading -- m", "read: found", "write failed: denied", "done -- m2",
    "workflow early", "noted", "compaction complete", "> again", "interrupted by user", "> and again",
    "error: The turn has failed: no quota" }
  eq(chat.lines(), lines)
  eq(T.reopen(chat.rows).lines(), lines)
end

-- How a workflow ended shows above the answer about it, also when the lead hears of it in the
-- middle of a turn.
do
  local chat = T.open()
  local lead = chat.lead()
  local function hears_of(workflow) lead.asks { role = "user", workflow = workflow, content = "[It ended.]" } end
  chat.workflow_ends("first")
  lead.starts()
  hears_of("first")
  chat.workflow_ends("second")
  chat.workflow_ends("third")
  lead.answers("about the first")
  hears_of("second")
  lead.answers("about the second")
  lead.ends()
  local lines = { "workflow first", "about the first", "workflow second", "about the second", "workflow third" }
  eq(chat.lines(), lines)
  eq(T.reopen(chat.rows).lines(), lines)
end

-- A model says something and then calls a tool. That is the order on the screen, also when the
-- text came only with the whole answer.
do
  local chat = T.open()
  local lead = chat.lead()
  lead.starts()
  lead.hears("go")
  lead.answers("I will read it", { { "one", "read" } })
  eq(chat.lines(), { "> go", "I will read it", "read..." })
end

-- An answer that fails keeps on the screen what was read of it, and the model reads the same
-- afterwards.
for _, breaks_off in ipairs { false, true } do
  local chat = T.open()
  local lead = chat.lead()
  lead.starts()
  lead.hears("go")
  lead.says("half an")
  if breaks_off then
    lead.retries()
    lead.says("\n")
  end
  lead.fails("no quota")
  lead.ends("Failed", "no quota")
  for _, shown in ipairs { chat, T.reopen(chat.rows) } do
    eq(shown.lines(), { "> go", "half an", "error: The turn has failed: no quota" })
    local read = history.context(shown.state.histories, "lead").messages
    eq({ #read, read[3] }, { 3, { role = "assistant", content = "half an" } })
  end
end

-- Whether to ask again can help, only the provider knows.
for _, passing in ipairs { true, false } do
  local chat = T.open()
  local lead = chat.lead()
  lead.starts()
  lead.hears("go")
  lead.fails("no answer", { passing = passing or nil })
  lead.ends("Failed", "no answer")
  chat.shows("no answer")
  eq(chat.screen():find("You can retry the request.", 1, true) ~= nil, passing)
end

do -- while the lead works, the transcript ends with what it does, and follows it
  local chat = T.open()
  local lead = chat.lead()
  chat.sends("go")
  chat.shows("[thinking...]")
  eq(chat.widget("transcript").stick_to_end, true)
  lead.starts()
  lead.hears("go")
  lead.thinks("1. look\n2. tell")
  chat.shows("▼ thinking…\n  1. look\n  2. tell")
end

do -- each row keeps its own name when one above it goes away
  local chat = T.open()
  local lead = chat.lead()
  chat.sends("go")
  local id = chat.published[1].submission_id
  for _, title in ipairs { "first", "second" } do
    chat.hears { kind = "chat.error.append", title = title, message = "m" }
  end
  chat.screen()
  lead.starts()
  lead.hears("go", id)
  local names = {}
  for i, row in ipairs(chat.widget("transcript").child.child.children) do names[i] = row.key end
  eq(names, { "e1", "e2", "e3", "_append" })
end

-- A result shows as the model reads it. Of an image the chat says only that there is one.
do
  local chat = T.open()
  local lead = chat.lead()
  local image = { type = "media", media_type = "image/png", occurrence = "somewhere" }
  lead.starts()
  lead.hears("look")
  lead.answers("", { { "image" }, { "empty" }, { "failed" } })
  eq(chat.entry("empty").output, nil)
  lead.asks(result("image", image), result("empty", ""), result("failed", "no such file", { failed = true }))
  for _, shown in ipairs { chat, T.reopen(chat.rows) } do
    eq({ shown.entry("image").output, shown.entry("empty").output, shown.entry("failed").output },
      { "[Image result: image/png]", "", "no such file" })
    eq({ shown.entry("empty").error, shown.entry("failed").error }, { nil, true })
  end
end

-- An answer breaks off and the provider asks again. What the person was reading stays until
-- the answer is there, or for good when none comes.
do
  local BROKE_OFF = "— the answer broke off here, asking again —"
  local chat = T.open()
  local lead = chat.lead()
  -- What is written of the last answer.
  local function shown()
    local entries = require("frontend.chat.entries")
    local place = chat.state.entries:count()
    return table.concat(T.texts(entries.render(chat.state, chat.state.entries.list[place], place)), "\n")
  end

  lead.starts()
  lead.hears("whales?")
  lead.says("A whale is")
  lead.retries()
  eq({ shown(), chat.busy() }, { "A whale is\n" .. BROKE_OFF, true })

  lead.thinks("hm")
  eq(shown(), "A whale is\n" .. BROKE_OFF .. "\n▼ thinking…\n  hm")
  lead.says("Whales")
  eq(shown(), "A whale is\n" .. BROKE_OFF .. "\n▸ reasoning\nWhales")
  lead.retries()
  eq(shown(), "▸ reasoning\nA whale is\n" .. BROKE_OFF)

  -- The service had finished this much, and says it again.
  lead.says("A whale is")
  eq(shown(), "A whale is")
  lead.says(" big.")
  lead.answers("A whale is big.")
  lead.ends()
  eq(chat.lines(), { "> whales?", "A whale is big." })

  -- An answer without a text leaves nothing of the one before it either.
  lead.starts()
  lead.hears("more")
  lead.says("I will rea")
  lead.retries()
  lead.thinks("look")
  lead.answers("", { { "tool" } })
  eq(chat.lines(), { "> whales?", "A whale is big.", "> more", "[look] ", "read..." })
end

-- The user stops it then. The model reads later what there is on the screen.
for _, spoken in ipairs { false, true } do
  local chat = T.open()
  local lead = chat.lead()
  lead.starts()
  lead.hears("go")
  lead.says("first")
  lead.retries()
  if spoken then lead.says("second") end
  lead.is_cut_short(spoken and "second" or "first")
  lead.ends("Cancelled")
  local lines = { "> go", spoken and "second" or "first", "interrupted by user" }
  eq(chat.lines(), lines)
  eq(T.reopen(chat.rows).lines(), lines)
end

-- Results of workflows come in the order the workflows ended, never inside a turn
-- or while a tool runs.
do
  local chat = T.open()
  local lead = chat.lead()
  chat.workflow_ends("idle")
  eq(chat.lines(), { "workflow idle" })
  chat.shows("◆ mag result [async] · Label · 0s")
  chat.press("ctrl_o")
  chat.shows("nodes:  1 node")
  chat.shows("node  llm")
  chat.press("ctrl_o")
  chat.sends("go")
  local sent = chat.published[1].submission_id
  chat.workflow_ends("first")
  lead.starts()
  lead.hears("go", sent)
  chat.workflow_ends("second")
  lead.answers("", { { "tool" } })
  eq(chat.lines(), { "workflow idle", "> go", "read..." })
  eq(chat.press("escape"), {})
  eq(chat.press("escape"), { "chat.interrupt" })
  eq(chat.lines(), { "workflow idle", "> go", "read failed: interrupted", "workflow first", "workflow second" })
  -- The tool went to its end all the same.
  lead.adds(result("tool", "found"), { role = "assistant", content = "[interrupted by user]" })
  eq(chat.lines()[3], "read: found")
end

-- Nefor was killed in the middle of a turn. The call that was at work has the result that the
-- model reads, and the chat goes on. The next opening shows the same.
for _, workflow in ipairs { false, true } do
  local chat = T.open()
  local lead = chat.lead()
  if workflow then chat.workflow_ends("early") end
  lead.starts()
  lead.hears("go")
  lead.answers("", { { "tool" } })
  local again = T.reopen(chat.rows)
  local lines = { "> go", "read failed: " .. CUT_OFF }
  if workflow then table.insert(lines, 1, "workflow early") end
  eq({ again.lines(), again.busy() }, { lines, false })
  eq(again.press("escape"), {})
  eq(again.sends("next"), { "chat.input.submit" })

  chat.saves_a_new_opening()
  chat.uses("p", "m")
  lead.starts()
  lead.hears("next")
  lead.answers("yes")
  lead.ends()
  lines[#lines + 1], lines[#lines + 2] = "> next", "yes"
  eq(T.reopen(chat.rows).lines(), lines)
end

-- The same for a workflow that ran then. Its call has a result already: that it started.
do
  local chat = T.open()
  local lead = chat.lead()
  local function workflow(kind, run_id, conversation_id)
    chat.saves({ kind = "workflow." .. kind, run_id = run_id, run_name = run_id .. "-name", conversation_id = conversation_id }, "lead-workflow")
  end
  lead.starts()
  lead.hears("go")
  lead.answers("", { { "tool" } })
  workflow("started", "early", "lead")
  workflow("started", "late", "lead")
  workflow("started", "of another agent", "worker")
  lead.asks(result("tool", "it runs", { started_workflow = true }))
  chat.workflow_ends("early")
  workflow("ended", "early", "lead")
  local lines = { "> go", "read: it runs", "workflow early",
    "workflow late: The workflow late-name was stopped halfway, so its work may be not done/partially done/fully done. "
      .. "Check before you run it again." }
  local again = T.reopen(chat.rows)
  eq(again.lines(), lines)
  again.shows("◆ mag result [async] · late-name\n  The workflow late-name was stopped halfway")
  again.press("ctrl_o")
  again.shows("run_id: late\n  error:\n  The workflow late-name was stopped halfway")

  -- The lead hears of it with the next prompt, and the user has read it.
  chat.saves_a_new_opening()
  chat.uses("p", "m")
  lead.starts()
  lead.asks({ role = "user", workflow = "late", content = lines[4] }, { role = "user", content = "next" })
  lead.answers("yes")
  lead.ends()
  lines[5], lines[6] = "> next", "yes"
  eq(T.reopen(chat.rows).lines(), lines)
end

-- A call that waited for the user to allow it never ran, and the file tells so.
do
  local chat = T.open()
  local lead = chat.lead()
  lead.starts()
  lead.hears("go")
  lead.answers("", { { "runs" }, { "waits", "write" } })
  for _, id in ipairs { "runs", "waits" } do
    chat.saves({ kind = "tool-gate.tool.invoke", id = "request for " .. id,
      invocation = { conversation_id = "lead", tool_call_id = id } }, "mag")
  end
  chat.saves({ kind = "chat.tool.permission_request", id = "request for waits", tool = "write", args = {} }, "tool-gate")
  eq(T.reopen(chat.rows).lines(), { "> go", "read failed: " .. CUT_OFF,
    "write failed: This tool was not run, because the user had not allowed it yet." })
end

-- What was sent and never read comes back into the input, before what is typed while the session
-- loads. What the user took back themselves, or an earlier nefor gave back, doesn't.
do
  local chat = T.open()
  local lead = chat.lead()
  local function sends(id, text) chat.saves({ kind = "chat.input.submit", text = text, submission_id = id }, "nefor-tui") end
  sends("0", "given back before")
  chat.saves_a_new_opening()
  sends("1", "go")
  lead.starts()
  lead.hears("go", "1")
  sends("2", "taken back")
  chat.saves({ kind = "chat.interrupt" }, "nefor-tui")
  sends("3", "read later")
  sends("4", "first")
  sends("5", "second")
  lead.answers("done")
  lead.asks({ role = "user", content = "read later", submission_ids = { "3" } })
  lead.answers("done")
  lead.ends()
  -- Quitting stops everything too, but takes nothing back.
  chat.saves({ kind = "chat.interrupt_all" }, "nefor-tui")
  local again = T.open { operation = "resume", session_id = "s", request_id = "r" }
  again.types("typed")
  again.hears(require("frontend.saved_session").prepare(chat.rows, "s"))
  eq(again.lines(), { "> go", "done", "> read later", "done" })
  eq(again.commands, { { kind = "set_value", key = "input", expected = "typed", value = "first\nsecond typed" } })
end

do -- entries go away and move while others change
  local chat = T.open()
  local lead = chat.lead()
  chat.sends("sent")
  local sent = chat.published[1].submission_id
  lead.starts()
  lead.hears("typed elsewhere")
  chat.sends("queued")
  local queued = chat.published[1].submission_id
  chat.hears { kind = "chat.error.append", title = "e", message = "m" }
  lead.says("half ")
  lead.says("an ")
  eq(chat.lines(), { "> (sent) sent", "> typed elsewhere", "> (queued) queued", "error: e: m", "half an ..." })
  lead.answers("half an answer", { { "tool" } })
  lead.asks(result("tool", "found"), { role = "user", content = "sent\nqueued", submission_ids = { sent, queued } })
  eq(chat.lines(), { "> typed elsewhere", "error: e: m", "half an answer", "read: found", "> sent\nqueued" })
end

-- Going back to a prompt.
do
  local function used(tokens) return { duration_ms = 42, latest_response_usage = { kind = "completed_response", total_tokens = tokens } } end
  local chat = T.open()
  local lead = chat.lead()
  lead.starts()
  lead.hears("first")
  lead.answers("answer", nil, used(30))
  lead.ends()
  lead.starts()
  lead.hears("second\nline")
  lead.answers("more", nil, used(110))
  lead.ends()
  eq(chat.state.current_context_tokens, 110)

  chat.press("escape", "escape")
  chat.shows("second line")
  eq(chat.press("up", "down", "space"), { "conversation.rewound" })
  eq({ chat.published[1].length, chat.published[1].keep }, { 5, 3 })
  chat.is_heard()
  eq(chat.lines(), { "> first", "answer" })
  eq({ chat.state.entries:find("answer", "lead 2") }, {}, "what was left behind isn't found any more")
  eq({ chat.state.input_value, chat.state.current_context_tokens, chat.entry("lead 1").duration_ms }, { "second\nline", 30, 42 })
  chat.shows("Rewound")
  local reopened = T.reopen(chat.rows)
  eq({ reopened.lines(), reopened.state.input_value }, { { "> first", "answer" }, "" })
  eq(reopened.commands, {}, "it stays at its newest message")
  eq(reopened.press("escape", "escape", "space"), { "conversation.rewound" })
  eq({ reopened.published[1].length, reopened.published[1].keep }, { 3, 1 })

  chat.sends("other")
  eq({ chat.lines()[3], chat.state.input_value }, { "> (sent) other", "" })
  local id = chat.published[1].submission_id
  lead.starts()
  lead.hears("other", id)
  lead.answers("so")
  lead.ends()

  -- A workflow ends while the person chooses, and the lead has already answered.
  chat.wait(1000)
  chat.press("escape", "escape", "space")
  local asked = chat.published[1]
  lead.starts()
  lead.asks { role = "user", workflow = "w", content = "It ended." }
  lead.answers("I see")
  lead.ends()
  chat.reads("nefor-tui", asked)
  chat.shows("The conversation changed before this rewind could be applied.")
  eq(#chat.lines(), 5)
end

-- Behind a compaction the user can go back too. What it made shorter counts in full again.
do
  local chat = T.open()
  local lead = chat.lead()
  for _, text in ipairs { "one", "two" } do
    lead.starts()
    lead.hears(text)
    lead.answers("yes")
    lead.ends()
  end
  lead.compacts("compact")
  lead.compaction_ends("compact", "compacted")
  chat.press("escape", "escape", "space")
  chat.is_heard()
  eq(chat.lines(), { "> one", "yes" })
  eq(T.reopen(chat.rows).lines(), { "> one", "yes" })
end

-- Wherever the file ends, the session opens, shows what there is and waits for the
-- person. What was still running doesn't run any more, and its result is not made up.
do
  local chat = T.open()
  local lead = chat.lead()
  lead.starts()
  lead.hears("question")
  lead.thinks("why")
  lead.says("partial")
  lead.answers("partial", { { "tool" } })
  chat.workflow_ends("early")
  for count = 0, #chat.rows do
    local reopened = T.reopen(table.move(chat.rows, 1, count, 1, {}))
    eq({ reopened.busy(), reopened.state.opening }, { false }, count)
    for _, shown in ipairs(reopened.lines()) do assert(not shown:find("...", 1, true), shown) end
  end
  local reopened = T.reopen(chat.rows)
  eq(reopened.lines(), { "> question", "[why] partial", "read failed: " .. CUT_OFF, "workflow early" })
  reopened.workflow_ends("new")
  eq(reopened.lines()[5], "workflow new")
end

-- The model is told that its context gets full, and the user sees that in the status line only.
do
  local chat = T.open()
  local lead = chat.lead()
  lead.starts()
  lead.hears("question")
  lead.answers("", { { "tool" } })
  lead.asks(result("tool", "found"), { role = "system", until_compacted = true, content = "nearly full" })
  lead.answers("yes")
  lead.ends()
  eq(chat.lines(), { "> question", "read: found", "yes" })
  chat.press("escape", "escape", "space")
  eq(chat.published[1].length, 6)
end

-- The columns of a block line up in any alphabet, and the terminal draws its background.
do
  local chat = T.open()
  chat.hears { kind = "chat.graph_result.append", run_id = "run", status = "success",
    nodes = { { id = "поиск", role = "llm" }, { id = "review", role = "llm" } } }
  chat.press("ctrl_o")
  chat.shows("  run_id: run\n  nodes:  2 nodes\n")
  chat.shows("  nodes:\n    поиск   llm\n    review  llm")
end

-- A workflow that the user stopped has not failed.
do
  local chat = T.open()
  chat.hears { kind = "chat.graph_result.append", run_id = "run", run_name = "slow1", invocation_label = "slow1.mag",
    status = "stopped", duration_ms = 12000 }
  chat.shows("◆ mag result [async] · slow1.mag · stopped · 12s")
  chat.press("ctrl_o")
  chat.shows("◇ mag result [async] · slow1.mag · stopped · 12s")
end

-- The numbers for /raw go on where the saved session stopped.
do
  local chat = T.open()
  local lead = chat.lead()
  lead.starts()
  lead.hears("go")
  lead.answers("", { { "old" } })
  local reopened = T.reopen(chat.rows)
  eq(reopened.entry("old").raw_number, 1)
  local again = reopened.lead()
  again.starts()
  again.hears("go on")
  again.answers("", { { "new" } })
  eq(reopened.entry("new").raw_number, 2)
end

-- A call shows while it runs. One that starts a workflow waits until it is known
-- how that goes on.
do
  local chat = T.open()
  local lead = chat.lead()
  local function offers(name, lifecycle)
    local display = require("nefor.tool_display").generic(name .. " a thing")
    display.lifecycle = lifecycle
    return { name = name, display = display }
  end
  chat.hears { kind = "tool.register", tools = { offers("read"), offers("mag-apply", "delayed") } }
  lead.starts()
  lead.hears("go")
  lead.answers("", { { "one", "read" }, { "two", "mag-apply" }, { "three", "mag-apply" } })
  chat.shows("read a thing …")
  assert(not chat.screen():find("mag-apply", 1, true))
  lead.asks(result("one", "text"), result("two", "running", { started_workflow = true }), result("three", "its result"))
  chat.shows("mag-apply a thing [async]")
  chat.shows("mag-apply a thing [sync]")
end

-- The tools say how their calls are shown only after a saved session is on screen. Its calls
-- are then shown that way too.
do
  local saved = T.open()
  local lead = saved.lead()
  lead.starts()
  lead.hears("go")
  lead.answers("", { { "one", "read_file", { path = "notes.md" } } })
  lead.asks(result("one", "text"))
  lead.answers("", { { "two", "mag-apply" } })
  local chat = T.reopen(saved.rows)
  chat.shows("▸ read_file")
  local display = require("nefor.tool_display").generic("Read")
  display.compact.primary = { label = "path", select = { source = "args", path = "path" }, kind = "path" }
  local delayed = require("nefor.tool_display").generic("Run workflow")
  delayed.lifecycle = "delayed"
  chat.hears { kind = "tool.register", tools = { { name = "read_file", display = display }, { name = "mag-apply", display = delayed } } }
  assert(not chat.screen():find("read_file", 1, true), chat.screen())
  chat.shows("▸ Run workflow\n")
  chat.shows("▸ Read · \nnotes.md")
  chat.types("/raw ")
  eq(chat.state.completion.matches[2].hint, "Read · notes.md")
end

-- A path that is too long for its line loses its beginning. What the call does stays, and so
-- does the way its result comes.
do
  local chat = T.open()
  local lead = chat.lead()
  local display = require("nefor.tool_display").generic("Run workflow")
  display.compact.primary = { label = "path", select = { source = "args", path = "path" }, kind = "path" }
  display.lifecycle = "delayed"
  chat.hears { kind = "tool.register", tools = { { name = "mag-apply", display = display } } }
  lead.starts()
  lead.hears("go")
  lead.answers("", { { "one", "mag-apply", { path = "flows/review.mag" } } })
  lead.asks(result("one", "running", { started_workflow = true }))
  local label, path = table.unpack(chat.widget("e2").children[1].children[1].children)
  eq({ label.content, path.child.content, path.child.wrap },
    { "▸ Run workflow [async] · ", "flows/review.mag", "tail_ellipsis" })
end

-- Only the lead's conversation is shown.
do
  local chat = T.open()
  local lead = chat.lead()
  local worker = chat.agent("worker", "subagent")
  worker.starts()
  worker.hears("not the lead")
  worker.answers("not the lead")
  lead.starts()
  lead.hears("the lead")
  worker.ends()
  worker.compacts("worker's")
  lead.answers("yes")
  eq(chat.lines(), { "> the lead", "yes" })
  eq(T.reopen(chat.rows).lines(), { "> the lead", "yes" })
end
