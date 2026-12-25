-- What the transcript shows of a conversation: while it happens, after a rewind,
-- and when its session is opened again.
local T = dofile(_repo_root .. "/examples/nefor-agent/tests/chat/harness.lua")
local eq = T.eq

-- A session with a bit of everything. Its file opens to the same transcript.
do
  local chat = T.open()
  local lead = chat.lead()
  lead.message("rules", "system", "system prompt")
  lead.add("turn_started", { turn_id = "one", run_id = "run" })
  lead.message("first", "user", "read both", { turn_id = "one" })
  lead.add("message_started", { message_id = "calls", role = "assistant", turn_id = "one" })
  lead.add("content_chunk_appended", { message_id = "calls", chunk = { kind = "reasoning", data = "why" } })
  eq(chat.lines(), { "> read both", "[why] ..." })
  lead.add("content_chunk_appended", { message_id = "calls", chunk = { kind = "text", data = "reading" } })
  lead.add("tool_exchange_started", { message_id = "calls", exchange_id = "x:unnamed" })
  eq(#chat.lines(), 2, "a call shows once its tool is known")
  lead.add("tool_call_completed", { exchange_id = "x:unnamed", call = { id = "unnamed", name = "read", arguments = { path = "a" } } })
  lead.call("calls", "wrong", "write", { path = "b" })
  eq(chat.entry("x:unnamed").arguments, { path = "a" })
  lead.add("message_completed", { message_id = "calls", model = "m" })
  lead.add("tool_result_recorded", { exchange_id = "x:unnamed", result = { summary = "found" }, completion_delivery = "async" })
  lead.add("tool_error_recorded", { exchange_id = "x:wrong", error = "denied" })
  eq(chat.lines(), { "> read both", "[why] reading -- m", 'read: {"summary":"found"}', "write failed: [tool error] denied" })
  eq(chat.entry("x:unnamed").completion_delivery, "async")
  chat.workflow_ends("early")
  lead.message("answer", "assistant", "done", { turn_id = "one" })
  eq(#chat.lines(), 5, "a workflow's result waits for the end of the turn")
  lead.add("turn_completed", { turn_id = "one", run_id = "run", detail = { model = "m2", duration_ms = 42, usage = { output_tokens = 3 } } })
  eq({ chat.entry("answer").duration_ms, chat.entry("answer").output_tokens }, { 42, 3 })

  lead.message("told", "user", "[mag_run(run_id=early) result]", { input_cause = "internal_async_completion" })
  lead.add("context_compaction_completed", lead.compacted(lead.compact("compact", 2)))
  lead.add("turn_started", { turn_id = "two", run_id = "run" })
  lead.message("second", "user", "again", { turn_id = "two" })
  lead.add("turn_interrupted", { turn_id = "two", run_id = "run", detail = { reason = "stopped by the person" } })
  lead.add("turn_started", { turn_id = "three", run_id = "run" })
  lead.message("third", "user", "and again", { turn_id = "three" })
  lead.add("turn_failed", { turn_id = "three", run_id = "run", detail = { error = "no quota" } })
  eq(chat.busy(), false)
  local lines = { "> read both", "[why] reading -- m", 'read: {"summary":"found"}', "write failed: [tool error] denied", "done -- m2",
    "workflow early", "compaction complete", "> again", "stopped by the person", "> and again",
    "error: Conversation failed: no quota" }
  eq(chat.lines(), lines)
  eq(T.reopen(chat.rows).lines(), lines)
end

do -- while the lead works, the transcript ends with what it does, and follows it
  local chat = T.open()
  local lead = chat.lead()
  chat.sends("go")
  chat.shows("[thinking...]")
  eq(chat.widget("transcript").stick_to_end, true)
  lead.add("message_started", { message_id = "answer", role = "assistant" })
  lead.add("content_chunk_appended", { message_id = "answer", chunk = { kind = "reasoning", data = "1. look\n2. tell" } })
  chat.shows("▼ thinking…\n  1. look\n  2. tell")
end

do -- each row keeps its own name when one above it goes away
  local chat = T.open()
  chat.lead()
  chat.sends("go")
  local id = chat.published[1].submission_id
  for _, title in ipairs { "first", "second" } do
    chat.hears { kind = "chat.error.append", title = title, message = "m", non_terminal = true }
  end
  chat.screen()
  chat.hears { kind = "agentic_loop.request_completed", request_id = id, status = "error", error = { code = "lead_run_ended" } }
  local names = {}
  for i, row in ipairs(chat.widget("transcript").child.child.children) do names[i] = row.key end
  eq(names, { "e1", "e2", "e3", "_append" })
end

-- A result shows as the model reads it. Of an image the chat says only that there is one.
do
  local model_context = require("libs.model-context").new { result_bytes = 2000, round_bytes = 3000 }
  local chat = T.open()
  local lead = chat.lead()
  local calls = { "image", "long", "longer", "empty", "failed" }
  lead.add("message_started", { message_id = "calls", role = "assistant" })
  for _, id in ipairs(calls) do lead.call("calls", id, id) end
  lead.add("message_completed", { message_id = "calls" })
  local function ends(id, fields, kind)
    fields.exchange_id = "x:" .. id
    lead.add("message_started", { message_id = "r:" .. id, role = "tool", tool_call_id = id })
    lead.add(kind or "tool_result_recorded", fields)
    lead.add("message_completed", { message_id = "r:" .. id })
  end
  local function long(letter)
    local cut, size = model_context.prepare_text(letter:rep(3000))
    return { result = cut, original_size = size, output_path = "full/" .. letter, context_budget = 1000 }
  end
  ends("longer", long("b"))
  ends("failed", { error = "no such file" }, "tool_error_recorded")
  ends("image", { result = { type = "media", media_type = "image/png", data = "YQ==" } })
  ends("long", long("a"))
  eq(chat.entry("x:empty").output, nil)
  ends("empty", { result = "" })
  local reopened = T.reopen(chat.rows)
  for _, id in ipairs(calls) do
    local shown = id == "image" and "[Image result: image/png]" or require("libs.conversation-manager.projection").tool_result_text(lead.state(), id)
    eq(chat.entry("x:" .. id).output, shown, id)
    eq(reopened.entry("x:" .. id).output, shown, id .. " in a reopened session")
  end
  assert(chat.entry("x:long").output:find("Full output: full/a", 1, true))
  eq({ chat.entry("x:empty").output, chat.entry("x:failed").error }, { "", true })
end

-- An answer that the model has to correct leaves nothing, and neither does what the model was
-- told about it.
do
  local chat = T.open()
  local lead = chat.lead()
  lead.add("turn_started", { turn_id = "turn", run_id = "run" })
  lead.message("question", "user", "question", { turn_id = "turn" })
  for _, ending in ipairs { "message_completed", "message_interrupted" } do
    lead.add("message_started", { message_id = ending, role = "assistant", turn_id = "turn" })
    lead.add("content_chunk_appended", { message_id = ending, chunk = { kind = "text", data = "no JSON" } })
    eq(chat.lines(), { "> question", "no JSON..." })
    lead.add(ending, { message_id = ending, visibility = "diagnostic" })
    eq(chat.lines(), { "> question" })
  end
  lead.message("correction", "user", "your answer was no JSON", { visibility = "diagnostic" })
  lead.message("answer", "assistant", "right", { turn_id = "turn" })
  lead.add("turn_completed", { turn_id = "turn", run_id = "run" })
  eq(chat.lines(), { "> question", "right" })
  eq(T.reopen(chat.rows).lines(), { "> question", "right" })

  -- With nothing in its place, the turn has no answer at all.
  lead.add("turn_started", { turn_id = "next", run_id = "run" })
  lead.add("message_started", { message_id = "gone", role = "assistant", turn_id = "next" })
  lead.add("content_chunk_appended", { message_id = "gone", chunk = { kind = "text", data = "partial" } })
  lead.add("message_interrupted", { message_id = "gone", visibility = "diagnostic" })
  lead.add("turn_failed", { turn_id = "next", run_id = "run", detail = { model = "m", error = "unreadable" } })
  eq(chat.lines(), { "> question", "right", "error: Conversation failed: unreadable" })
end

-- An answer breaks off and the provider asks again. What the person was reading stays until
-- the answer is there, or for good when none comes.
do
  local BROKE_OFF = "— the answer broke off here, asking again —"
  local chat = T.open()
  local lead = chat.lead()

  local function says(message_id, kind, data)
    lead.add("content_chunk_appended", { message_id = message_id, chunk = { kind = kind, data = data } })
  end
  local function starts(turn_id, message_id)
    lead.add("message_started", { message_id = message_id, role = "assistant", turn_id = turn_id })
  end
  local function breaks_off(message_id)
    lead.add("message_interrupted", { message_id = message_id, visibility = "discarded" })
  end
  -- What is written of the last answer.
  local function shown()
    local entries = require("frontend.chat.entries")
    local place = chat.state.entries:count()
    return table.concat(T.texts(entries.render(chat.state, chat.state.entries.list[place], place)), "\n")
  end

  lead.add("turn_started", { turn_id = "turn", run_id = "run" })
  starts("turn", "first")
  says("first", "text", "A whale is")
  breaks_off("first")
  eq({ shown(), chat.busy() }, { "A whale is\n" .. BROKE_OFF, true })

  starts("turn", "second")
  says("second", "reasoning", "hm")
  eq(shown(), "A whale is\n" .. BROKE_OFF .. "\n▼ thinking…\n  hm")
  says("second", "text", "Whales")
  eq(shown(), "A whale is\n" .. BROKE_OFF .. "\n▸ reasoning\nWhales")
  breaks_off("second")
  eq(shown(), "▸ reasoning\nA whale is\n" .. BROKE_OFF)

  -- The service had finished this much, and says it again.
  starts("turn", "third")
  says("third", "text", "A whale is")
  eq(shown(), "A whale is")
  says("third", "text", " big.")
  lead.add("message_completed", { message_id = "third" })
  lead.add("turn_completed", { turn_id = "turn", run_id = "run" })
  eq(chat.lines(), { "A whale is big." })

  -- An answer without a text leaves nothing of the one before it either.
  lead.add("turn_started", { turn_id = "next", run_id = "run" })
  starts("next", "calls")
  says("calls", "text", "I will rea")
  breaks_off("calls")
  starts("next", "again")
  says("again", "reasoning", "look")
  lead.call("again", "tool")
  lead.add("message_completed", { message_id = "again" })
  eq(chat.lines(), { "A whale is big.", "[look] ", "read..." })
end

for _, spoken in ipairs { false, true } do
  local chat = T.open()
  local lead = chat.lead()
  lead.add("turn_started", { turn_id = "turn", run_id = "run" })
  for _, id in ipairs { "first", spoken and "second" or nil } do
    lead.add("message_started", { message_id = id, role = "assistant", turn_id = "turn" })
    lead.add("content_chunk_appended", { message_id = id, chunk = { kind = "text", data = id } })
    if id == "first" then lead.add("message_interrupted", { message_id = id, visibility = "discarded" })
    else lead.add("message_interrupted", { message_id = id }) end
  end
  lead.add("turn_interrupted", { turn_id = "turn", run_id = "run", detail = { reason = "interrupt" } })
  eq(chat.lines(), { spoken and "second" or "first", "interrupt" })
  eq(T.reopen(chat.rows).lines(), spoken and { "second", "interrupt" } or { "interrupt" })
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
  local sent = chat.published[1]
  chat.workflow_ends("first")
  lead.add("turn_started", { turn_id = "turn", run_id = "run" })
  lead.message("go", "user", "go", { turn_id = "turn", submission_ids = { sent.submission_id } })
  chat.workflow_ends("second")
  lead.add("message_started", { message_id = "calls", role = "assistant", turn_id = "turn" })
  lead.call("calls", "tool")
  lead.add("message_completed", { message_id = "calls" })
  eq(chat.lines(), { "workflow idle", "> go", "read..." })
  eq(chat.press("escape"), {})
  eq(chat.press("escape"), { "chat.interrupt" })
  eq(chat.lines(), { "workflow idle", "> go", "read failed: interrupted", "workflow first", "workflow second" })
end

-- Nefor was killed in the middle of a turn. When the session opens again, the manager
-- ends what was left open, and the chat goes on.
for _, workflow in ipairs { false, true } do
  local chat = T.open()
  local lead = chat.lead()
  if workflow then chat.workflow_ends("early") end
  lead.add("turn_started", { turn_id = "turn", run_id = "run" })
  lead.message("go", "user", "go", { turn_id = "turn" })
  lead.add("message_started", { message_id = "calls", role = "assistant", turn_id = "turn" })
  lead.call("calls", "tool")
  lead.add("message_completed", { message_id = "calls" })
  local again, count = T.reopen(chat.rows), #chat.rows
  require("libs.conversation-manager.left-open").close(lead.state(), function(fact) lead.add(fact.kind, fact) end)
  for i = count + 1, #chat.rows do
    local message = nefor.json.decode(chat.rows[i].payload)
    again.hears(message.body)
  end
  local lines = { "> go", "read failed: [tool error] Nefor stopped before this tool returned", "Nefor stopped before this turn ended" }
  if workflow then table.insert(lines, 1, "workflow early") end
  eq({ again.lines(), again.busy() }, { lines, false })
  eq(T.reopen(chat.rows).lines(), lines)
  eq(again.press("escape"), {})
  eq(again.sends("next"), { "chat.input.submit" })
end

do -- entries go away and move while others change
  local chat = T.open()
  local lead = chat.lead()
  local function says(text)
    lead.add("content_chunk_appended", { message_id = "answer", chunk = { kind = "text", data = text } })
  end
  chat.sends("lost")
  local lost = chat.published[1].submission_id
  lead.add("turn_started", { turn_id = "turn", run_id = "run" })
  lead.message("prompt", "user", "typed elsewhere", { turn_id = "turn" })
  lead.add("message_started", { message_id = "calls", role = "assistant", turn_id = "turn" })
  lead.call("calls", "slow")
  lead.add("message_completed", { message_id = "calls" })
  lead.add("message_started", { message_id = "answer", role = "assistant", turn_id = "turn" })
  says("half ")
  chat.sends("queued")
  local queued = chat.published[1].submission_id
  chat.hears { kind = "chat.error.append", title = "e", message = "m", non_terminal = true }
  eq(chat.lines(), { "> (sent) lost", "> typed elsewhere", "read...", "half ...", "> (queued) queued", "error: e: m" })

  -- The first entry goes, and all others move up.
  chat.hears { kind = "agentic_loop.request_completed", request_id = lost, status = "error", error = { code = "lead_run_ended" } }
  says("an ")
  lead.add("tool_result_recorded", { exchange_id = "x:slow", result = "found" })
  local rest = { "> typed elsewhere", "read: found", "half an ...", "> (queued) queued", "error: e: m",
    "error: Lead unavailable: Lead host has ended; open a new session" }
  eq(chat.lines(), rest)

  -- The queued prompt is taken: it goes to the end.
  lead.message("next", "user", "queued", { submission_ids = { queued } })
  says("answer")
  lead.add("message_completed", { message_id = "answer" })
  table.remove(rest, 4)
  rest[3], rest[6] = "half an answer", "> queued"
  eq(chat.lines(), rest)
end

-- Going back to a prompt.
do
  local chat = T.open()
  local lead = chat.lead()
  lead.add("turn_started", { turn_id = "one", run_id = "run" })
  lead.message("first", "user", "first", { turn_id = "one" })
  lead.message("answer", "assistant", "answer", { turn_id = "one" })
  lead.add("turn_completed", { turn_id = "one", run_id = "run", detail = { duration_ms = 42 } })
  lead.add("response_usage_recorded", { request_id = "r1", provider = "p", model = "m",
    latest_response_usage = { kind = "completed_response", total_tokens = 30 } })
  lead.message("typed", "user", "second\nline")
  lead.add("message_started", { message_id = "open", role = "user" })
  lead.add("message_interrupted", { message_id = "open" })
  lead.message("reply", "assistant", "more")
  lead.add("response_usage_recorded", { request_id = "r2", provider = "p", model = "m",
    latest_response_usage = { kind = "completed_response", total_tokens = 110 } })
  eq(chat.state.current_context_tokens, 110)

  chat.press("escape", "escape")
  chat.shows("second line")
  eq(chat.press("up", "down", "space"), { "conversation.rewind.request" })
  local asked = chat.published[1]
  eq({ asked.message_id, asked.expected_head }, { "typed", "reply" })
  lead.rewind("typed")
  eq(chat.lines(), { "> first", "answer" })
  eq({ chat.state.entries:find("message", "reply") }, {}, "what was left behind isn't found any more")
  eq({ chat.state.input_value, chat.state.current_context_tokens, chat.entry("answer").duration_ms }, { "second\nline", 30, 42 })
  chat.shows("Rewound")
  local reopened = T.reopen(chat.rows)
  eq({ reopened.lines(), reopened.state.input_value }, { { "> first", "answer" }, "" })
  eq(reopened.commands, {}, "it stays at its newest message")
  eq(reopened.press("escape", "escape", "space"), { "conversation.rewind.request" })
  eq(reopened.published[1].expected_head, "answer")

  lead.message("instead", "user", "other")
  eq({ chat.lines()[3], chat.state.input_value }, { "> other", "" })
  chat.wait(1000)
  chat.press("escape", "escape", "space")
  chat.hears({ kind = "conversation.rewind.rejected", request_id = chat.published[1].request_id, code = "stale_rewind_target" })
  chat.shows("The conversation changed before this rewind could be applied.")
end

-- Wherever the file ends, the session opens, shows what there is and waits for the
-- person. What was still running doesn't run any more, and its result is not made up.
do
  local chat = T.open()
  local lead = chat.lead()
  lead.add("turn_started", { turn_id = "one", run_id = "run" })
  lead.message("first", "user", "question", { turn_id = "one" })
  lead.add("message_started", { message_id = "answer", role = "assistant", turn_id = "one" })
  lead.add("content_chunk_appended", { message_id = "answer", chunk = { kind = "reasoning", data = "why" } })
  lead.add("content_chunk_appended", { message_id = "answer", chunk = { kind = "text", data = "partial" } })
  lead.call("answer", "tool")
  chat.workflow_ends("early")
  lead.add("message_interrupted", { message_id = "answer" })
  for count = 1, #chat.rows do
    local reopened = T.reopen(table.move(chat.rows, 1, count, 1, {}))
    eq({ reopened.busy(), reopened.state.opening }, { false }, count)
    for _, shown in ipairs(reopened.lines()) do assert(not shown:find("partial..", 1, true), shown) end
  end
  local reopened = T.reopen(chat.rows)
  eq(reopened.lines(), { "> question", "[why] partial", "read...", "workflow early" })
  reopened.workflow_ends("new")
  eq(reopened.lines()[5], "workflow new")
  local later = reopened.conversation("later")
  later.add("active_selected")
  eq(reopened.lines(), {}, "another conversation starts empty")
end

-- The file can end when the model was just told that its context gets full.
do
  local chat = T.open()
  local lead = chat.lead()
  lead.message("first", "user", "question")
  chat.workflow_ends("early")
  local now = lead.context { provider = "p", model = "m" }
  lead.add("context_notice_appended", { notice_id = "notice", message_id = "notice", text = "nearly full", provider = "p", model = "m",
    epoch_id = now.policy_state.epoch_id, history_id = now.history_id, expected_watermark = now.watermark,
    milestone_percent = 60, measured_percent = 60, total_tokens = 60, regular_window = 100 })
  local reopened = T.reopen(chat.rows)
  eq(reopened.press("escape", "escape", "space"), { "conversation.rewind.request" })
  eq(reopened.published[1].expected_head, "notice")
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

-- The numbers for /raw go on where the saved session stopped.
do
  local chat = T.open()
  local lead = chat.lead()
  lead.add("message_started", { message_id = "calls", role = "assistant" })
  lead.call("calls", "old")
  local reopened = T.reopen(chat.rows)
  eq(reopened.entry("x:old").raw_number, 1)
  local saved = #chat.rows
  lead.call("calls", "new")
  for i = saved + 1, #chat.rows do reopened.hears(nefor.json.decode(chat.rows[i].payload).body) end
  eq(reopened.entry("x:new").raw_number, 2)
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
  lead.add("message_started", { message_id = "calls", role = "assistant" })
  lead.call("calls", "one", "read")
  lead.call("calls", "two", "mag-apply")
  chat.shows("read a thing …")
  assert(not chat.screen():find("mag-apply", 1, true))
  lead.add("tool_result_recorded", { exchange_id = "x:one", result = "text" })
  lead.add("tool_result_recorded", { exchange_id = "x:two", result = "running", completion_delivery = "async" })
  chat.shows("mag-apply a thing [async]")
end

-- The tools say how their calls are shown only after a saved session is on screen. Its calls
-- are then shown that way too.
do
  local saved = T.open()
  local lead = saved.lead()
  lead.add("message_started", { message_id = "calls", role = "assistant" })
  lead.call("calls", "one", "read_file", { path = "notes.md" })
  lead.add("tool_result_recorded", { exchange_id = "x:one", result = "text" })
  lead.add("message_started", { message_id = "more calls", role = "assistant" })
  lead.call("more calls", "two", "mag-apply")
  local chat = T.reopen(saved.rows)
  chat.shows("▸ read_file")
  local display = require("nefor.tool_display").generic("Read")
  display.compact.primary = { label = "path", select = { source = "args", path = "path" }, kind = "path" }
  local delayed = require("nefor.tool_display").generic("Run workflow")
  delayed.lifecycle = "delayed"
  chat.hears { kind = "tool.register", tools = { { name = "read_file", display = display }, { name = "mag-apply", display = delayed } } }
  assert(not chat.screen():find("read_file", 1, true), chat.screen())
  chat.shows("▸ Run workflow …")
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
  chat.hears { kind = "tool.register", tools = { { name = "mag-apply", display = display } } }
  lead.add("message_started", { message_id = "calls", role = "assistant" })
  lead.call("calls", "one", "mag-apply", { path = "flows/review.mag" })
  lead.add("tool_result_recorded", { exchange_id = "x:one", result = "running", completion_delivery = "async" })
  local label, path = table.unpack(chat.widget("e1").children[1].children[1].children)
  eq({ label.content, path.child.content, path.child.wrap },
    { "▸ Run workflow [async] · ", "flows/review.mag", "tail_ellipsis" })
end

-- Only the conversation on screen is shown.
do
  local chat = T.open()
  local worker = chat.conversation("worker")
  worker.message("m", "assistant", "not the lead")
  local lead = chat.lead()
  lead.message("m", "assistant", "the lead")
  worker.message("m2", "assistant", "still not the lead")
  eq(chat.lines(), { "the lead" })
  eq(T.reopen(chat.rows).lines(), { "the lead" })
end
