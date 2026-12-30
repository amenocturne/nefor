-- The input line and the keys: what is sent, what waits, and how the person stops
-- things, quits or goes to another session.
local T = dofile(_repo_root .. "/examples/nefor-agent/tests/chat/harness.lua")
local eq = T.eq

do -- the terminal is told where a pasted picture goes, if one can be pasted
  eq(T.open().widget("input").pasted_images, "/pictures")
  eq(T.open(nil, { settings = { pasted_images_folder = false } }).widget("input").pasted_images, nil)
end

-- === Prompts ===

do -- a prompt shows at once, and what is sent while the lead works waits together
  local chat = T.open()
  local lead = chat.lead()
  local ids = {}
  for i, text in ipairs { "go", "same\ntext", "same\ntext", "last" } do
    eq(chat.sends(text), { "chat.input.submit" })
    eq(chat.published[1].text, text)
    ids[i] = chat.published[1].submission_id
    eq({ chat.commands[1].kind, chat.commands[1].key }, { "scroll_into_view", "transcript" })
  end
  eq(chat.lines(), { "> (sent) go", "> (queued) same\ntext\nsame\ntext\nlast" })

  lead.starts()
  lead.hears("go", "somebody else's")
  eq(chat.lines()[1], "> (sent) go", "the text says nothing about who sent it")
  lead.answers("answer")
  lead.hears("go", ids[1])
  lead.answers("another")
  lead.hears("same\ntext\nsame\ntext", ids[2], ids[3])
  eq(chat.lines(), { "> (queued) last", "> go", "answer", "> go", "another", "> same\ntext\nsame\ntext" })
  lead.answers("third")
  lead.hears("last", ids[4])
  eq(chat.lines()[7], "> last")
end

do -- what is sent during an answer stays below it
  local chat = T.open()
  local lead = chat.lead()
  lead.starts()
  lead.hears("go")
  for _, piece in ipairs { "one ", "two" } do lead.says(piece) end
  chat.sends("next")
  eq(chat.lines(), { "> go", "one two...", "> (queued) next" })
end

do -- the lead is gone: what it had not read comes back, also what is sent after that
  local chat = T.open()
  chat.lead()
  for _, text in ipairs { "sent", "one", "two" } do chat.sends(text) end
  chat.reads("lead", { kind = "lead.ended", message = "it can't be read" })
  local gone = "error: The lead has ended: it can't be read\nUse /resume or /new to go on."
  eq({ chat.lines(), chat.state.input_value, chat.busy() }, { { gone }, "sent one\ntwo ", false })
  chat.sends("again")
  chat.hears { kind = "lead.ended", message = "it can't be read" }
  eq({ chat.lines(), chat.state.input_value }, { { gone, gone }, "again " })
end

do -- a prompt from the command line shows too
  local chat = T.open()
  local lead = chat.lead()
  chat.hears { kind = "chat.input.submit", text = "from outside", submission_id = "cli" }
  eq({ chat.lines(), chat.busy() }, { { "> (sent) from outside" }, true })
  lead.starts()
  lead.hears("from outside", "cli")
  eq(chat.lines(), { "> from outside" })
end

do -- the up arrow brings back what was sent, also by an earlier nefor
  local prompt = "two\nlines\t\\n"
  T.open().sends(prompt)
  local chat = T.open()
  chat.press("up")
  eq(chat.state.input_value, prompt)
  chat.press("escape")
  eq(chat.state.input_value, "")
end

do -- the arrows go through all that was sent. The list ends at the oldest, and below the newest is the empty input
  local chat = T.open()
  for _, text in ipairs { "one", "two" } do chat.sends(text) end
  local function pressed(key)
    chat.press(key)
    return chat.state.input_value
  end
  eq({ pressed("up"), pressed("up"), pressed("down"), pressed("down") }, { "two", "one", "two", "" })
  for _ = 1, 60 do pressed("up") end
  local oldest = chat.state.input_value
  eq(pressed("up"), oldest)
  assert(pressed("down") ~= oldest)
  chat.types("draft")
  eq(pressed("up"), "draft", "only an empty input shows them")
end

do -- a file named with @ is sent with its text
  local path = nefor.fs.data_root() .. "/my notes.lua"
  local file = assert(io.open(path, "w"))
  file:write("text of the file")
  file:close()
  local chat = T.open()
  chat.sends("Read @\"" .. path .. "\", not @missing.txt.")
  eq(chat.published[1].text, "Read <file path=\"" .. path .. "\">\n```lua\ntext of the file\n```\n</file>, not @missing.txt.")
  chat.press("up")
  eq(chat.state.input_value, "Read @\"" .. path .. "\", not @missing.txt.")
end

do -- the terminal keeps what is typed, and is only told when the chat changes it
  local chat = T.open()
  chat.types("draft")
  eq({ chat.state.input_value, chat.commands }, { "draft", {} })
  chat.sends("draft")
  eq(#chat.commands, 1, "only the scrolling")
end

do -- while the sidebar has the keys, the input says how to come back
  local chat = T.open()
  chat.press("tab")
  chat.wait(500)
  chat.shows("can't focus an empty sidebar")
  chat.mag("run_started", { run_id = "run", run_name = "review", principal = "subagent" })
  chat.press("tab")
  eq({ chat.widget("input").focused, chat.widget("input").placeholder }, { false, "— Tab to return" })
  chat.press("tab")
  eq(chat.widget("input").focused, true)
  chat.press("shift_tab")
  eq(chat.widget("input").focused, false)
  chat.press("shift_tab")
  eq(chat.widget("input").focused, true)

  -- What is typed before the terminal has drawn that comes as keys, and isn't lost.
  chat.types("write")
  chat.press("tab", "a")
  eq(chat.state.input_value, "write")
  chat.press("tab", "space", "é")
  eq({ chat.state.input_value, chat.commands },
    { "write é", { { kind = "set_value", key = "input", expected = "write ", value = "write é" } } })
  chat.press("ctrl_x", "f5")
  eq(chat.state.input_value, "write é")

  -- Then the terminal types by itself again. It adds what the chat had to say in the meantime, and
  -- the chat doesn't change it back.
  chat.types("")
  chat.press("tab", "tab", "/", "q")
  eq(chat.commands, { { kind = "set_value", key = "input", expected = "/", value = "/q" } })
  for _, value in ipairs { "ui", "/ui", "/uit", "/quit" } do
    chat.types(value)
    eq({ chat.state.input_value, chat.commands }, { value, {} })
  end
end

-- === Completion ===

do -- paths, one folder at a time, without what nobody wants to name
  local listed = {}
  local list_dir = nefor.fs.list_dir
  local function listing(path)
    listed[#listed + 1] = path
    if path == "./notes/" then return { { name = "other.txt" }, { name = "alpine.txt" }, { name = "alpha.txt" } } end
    return { { name = ".hidden" }, { name = "a.py" }, { name = "node_modules", is_dir = true }, { name = "notes", is_dir = true },
      { name = "two words.md" } }
  end
  nefor.fs.list_dir = listing
  local chat = T.open()
  local function offered()
    local names = {}
    for i, match in ipairs((chat.state.completion or {}).matches or {}) do names[i] = match.name end
    return names
  end
  chat.types("Read @")
  eq(offered(), { "notes", "a.py", "two words.md" })
  chat.shows("notes/")
  chat.types("Read @N")
  chat.press("tab")
  eq(chat.commands, { { kind = "set_value", key = "input", expected = "Read @N", value = "Read @notes/" } })
  eq(offered(), { "alpha.txt", "alpine.txt", "other.txt" })
  chat.types("Read @notes/al")
  eq(offered(), { "alpha.txt", "alpine.txt" })
  chat.press("down", "tab")
  eq(chat.state.input_value, "Read @notes/alpine.txt")
  chat.types("Read @")
  chat.press("up")
  chat.types("Read @")
  chat.press("tab")
  eq(chat.state.input_value, "Read @\"two words.md\"", "the same text again keeps the place in the list")
  chat.types("Read @notes/z")
  chat.shows("no matches")
  chat.types("Read notes")
  eq(chat.state.completion, nil)
  chat.types("Read @notes/a")
  chat.press("escape")
  eq({ offered(), chat.state.input_value, listed }, { {}, "Read @notes/a", { ".", "./notes/" } })
  nefor.fs.list_dir = list_dir
end

do -- a list longer than its place on the screen shows the part with the cursor
  local chat = T.open()
  chat.types("/")
  local commands = chat.state.completion.matches
  local function rows() return chat.widget("input-field").children[1].children end
  local style = rows()[1].style
  assert(#rows() < #commands and rows()[2].style ~= style, "the row under the cursor stands out")
  chat.press("up")
  eq(rows()[#rows()].style, style)
  assert(rows()[#rows()].content:find(commands[#commands].name, 1, true))
end

do -- /raw offers the calls there are, also one that starts while the list is open
  local chat = T.open()
  local lead = chat.lead()
  lead.starts()
  lead.hears("go")
  chat.types("/raw ")
  chat.shows("no matches")
  lead.answers("", { { "one", "read_file" } })
  eq(#chat.state.completion.matches, 1)
end

do -- commands: Enter runs the one under the cursor
  local chat = T.open()
  chat.types("/he")
  chat.shows("/help")
  chat.sends("/he")
  eq(chat.state.popup.variant, "help")
  for _, row in ipairs { "Ctrl+B       toggle sidebar", "Esc Esc Esc", "x/X terminate one/all", "Home / End   jump to top / bottom", "/compact" } do
    chat.shows(row)
  end
  chat.shows("(Esc to close)")
  chat.press("escape")
  chat.sends("/nothing")
  chat.shows("Unknown command /nothing")
  chat.press("escape")
  chat.sends("/Users/me/a.png is broken")
  eq(chat.published[1].text, "/Users/me/a.png is broken")
end

-- === Esc ===

do -- once: the lead gets what is queued, when no second one follows
  local chat = T.open()
  chat.lead()
  chat.sends("go")
  eq(chat.press("escape"), {})
  eq(chat.wait(600), {}, "nothing is queued")
  chat.sends("hurry")
  chat.press("escape")
  eq(chat.wait(300), {})
  eq(chat.wait(300), { "chat.steer" })
end

do -- twice: the lead stops, and what was queued can be changed. Three times: so do all workflows
  local chat = T.open()
  local lead = chat.lead()
  chat.sends("go")
  local id = chat.published[1].submission_id
  lead.starts()
  lead.hears("go", id)
  chat.sends("queued")
  chat.types("draft")
  chat.press("escape")
  chat.wait(550)
  eq(chat.press("escape"), { "chat.interrupt" })
  eq({ chat.lines(), chat.state.input_value, chat.state.awaiting_answer }, { { "> go" }, "queued draft", false })
  eq(chat.wait(550), {}, "the timer of the first press has no say any more")
  eq(chat.press("escape"), { "chat.interrupt", "chat.workflows.terminate_requested" })
  eq(chat.published[2].scope, "all")

  chat.wait(601)
  chat.press("escape")
  chat.wait(601)
  eq(chat.press("escape"), {}, "two slow ones are not a double one")
  eq(chat.state.popup, nil)
end

do -- a prompt that the lead has not read yet comes back too, and the lead forgets it
  local chat = T.open()
  chat.lead()
  chat.sends("go")
  eq(chat.press("escape", "escape"), { "chat.interrupt" })
  eq({ chat.lines(), chat.state.input_value }, { {}, "go " })
end

do -- a new prompt starts the count again, however fast it comes
  local chat = T.open()
  chat.lead()
  chat.sends("go")
  eq(chat.press("escape", "escape"), { "chat.interrupt" })
  chat.sends("something else")
  eq(chat.press("escape"), {})
  eq(chat.state.awaiting_answer, true)
end

do -- while the lead is idle, the third one still stops all; later it only closes the list of prompts
  local chat = T.open()
  eq(chat.press("escape", "escape"), {})
  eq(chat.state.popup.variant, "rewind_picker")
  eq(chat.press("escape"), { "chat.interrupt", "chat.workflows.terminate_requested" })
  chat.wait(1000)
  chat.press("escape", "escape")
  chat.wait(1000)
  eq(chat.press("escape"), {})
  eq(chat.state.popup, nil)
end

do -- it first closes what is in the way
  local chat = T.open()
  chat.sends("go")
  chat.hears { kind = "chat.popup", level = "warn", message = "careful", source = "tool-gate" }
  chat.shows("from: tool-gate")
  chat.hears { kind = "chat.toast", text = "by the way" }
  chat.press("escape")
  eq(chat.state.popup, nil)
  eq(chat.press("escape", "escape"), { "chat.interrupt" }, "a notice isn't in the way")
end

do -- /stop
  local chat = T.open()
  local lead = chat.lead()
  eq(chat.sends("/stop"), {})
  lead.starts()
  eq(chat.sends("/stop"), { "chat.interrupt" })
  lead.ends("Cancelled")
  eq(chat.sends("/stop"), {})
  chat.sends("/compact")
  lead.compacts("one")
  eq(chat.sends("/stop"), { "chat.interrupt" })
end

do -- the sidebar asks before it ends a workflow; for the lead, only the turn that was meant
  local chat = T.open()
  local lead = chat.lead()
  chat.mag("run_started", { run_id = "lead-run", principal = "lead", run_name = "lead" })
  chat.mag("run_started", { run_id = "worker", principal = "subagent", run_name = "reviewer" })
  chat.press("tab", "home")
  eq(chat.press("x"), {})
  eq(chat.state.popup, nil, "the lead does nothing that could be stopped")
  lead.starts()
  chat.press("x")
  chat.shows("lead")
  eq(chat.press("y"), { "chat.interrupt" })
  chat.press("x")
  lead.ends("Cancelled")
  lead.starts()
  eq(chat.press("y"), {})

  chat.press("end", "x")
  chat.shows("reviewer")
  chat.press("n")
  eq(chat.press("x", "enter"), { "chat.workflows.terminate_requested", "mag.kill_run" })
  eq({ chat.published[1].scope, chat.published[1].run_id, chat.published[2].run_id }, { "one", "worker", "worker" })
  chat.press("x")
  chat.mag("run_complete", { run_id = "worker" })
  eq(chat.press("y"), {})
  eq(chat.press("X", "y"), { "chat.interrupt", "chat.workflows.terminate_requested" })
  eq(chat.published[2].scope, "all")
end

-- === Quitting ===

for _, what in ipairs { "nothing", "a turn", "a draft", "a popup" } do -- Ctrl+C twice, close together
  local chat = T.open()
  if what == "a turn" then chat.sends("go") elseif what == "a draft" then chat.types("draft")
  elseif what == "a popup" then chat.sends("/help") end
  chat.press("ctrl_c")
  chat.wait(500)
  chat.shows("Press Ctrl+C twice to exit")
  eq(chat.press("ctrl_c"), { "chat.interrupt_all", "exit" }, what)
end

do -- a late second press asks again, and so does one after anything else
  local chat = T.open()
  chat.press("ctrl_c")
  chat.wait(601)
  chat.shows("Press Ctrl+C twice to exit")
  eq(chat.press("ctrl_c"), {})
  chat.types("no")
  assert(not chat.screen():find("Press Ctrl+C", 1, true))
  eq(chat.press("ctrl_c"), {})
  eq(chat.press("ctrl_d"), { "chat.interrupt_all", "exit" })
  eq(chat.sends("/quit"), { "chat.interrupt_all", "exit" })
end

-- === Sessions ===

do -- nefor was just started, and the terminal knows of no input yet. What is typed is in it later
  local chat = T.open(nil, { is_starting = true })
  chat.shows("Opening session…")
  assert(not chat.screen():find("Welcome", 1, true), "it doesn't look ready")
  eq(chat.widget("input").focused, true)
  chat.press("h", "i")
  eq(chat.commands, { { kind = "set_value", key = "input", expected = "h", value = "hi" } })
  chat.types("hi there")
  eq({ chat.sends("hi there"), chat.commands[1].value }, { {}, "hi there" }, "nobody can read it yet")
  chat.starts()
  eq({ chat.state.input_value, chat.commands, chat.widget("input").focused }, { "hi there", {}, true })
end

do -- before the session opens the person can only type and quit, and sees what it waits for
  local chat = T.open { operation = "new", request_id = "r" }
  chat.hears { kind = "frontend.waiting_for", names = { "basic-tools", "mag" } }
  chat.types("draft")
  for _, line in ipairs { "draft", "/new", "/model" } do eq(chat.sends(line), {}, line) end
  eq({ #chat.lines(), chat.state.popup, chat.state.input_value }, { 0, nil, "draft" })
  chat.hears { kind = "sessions.session_start", session_id = "s", producer_id = "p" }
  chat.shows("[waiting for basic-tools, mag to start…]")
  chat.hears { kind = "frontend.waiting_for", names = {} }
  assert(not chat.screen():find("[waiting for", 1, true))
  eq({ chat.state.input_value, chat.sends("draft") }, { "draft", { "chat.input.submit" } })
end

do -- also before a session opens after /new, and there is nothing to stop yet
  local function opening() return T.open { operation = "new", request_id = "r" } end
  eq(opening().press("ctrl_d"), { "exit" })
  eq(opening().sends("/quit"), { "exit" })
  local chat = opening()
  eq(chat.press("ctrl_c"), {})
  chat.wait(500)
  chat.shows("Press Ctrl+C twice to exit")
  eq(chat.press("ctrl_c"), { "exit" })
end

do -- /new and /resume leave for another nefor. When it can't have the session, this one goes on
  for line, resume in pairs { ["/new"] = false, ["/clear"] = false, ["/resume saved copied-with-it"] = "saved" } do
    local chat = T.open()
    eq(chat.sends(line), { "switch_session" })
    eq({ chat.effect.request.resume or false, type(chat.effect.request.request_id) }, { resume, "string" })
    eq(chat.sends("too late"), {})
    chat.hears { kind = "frontend.switch_refused", message = "disk unavailable" }
    eq(chat.lines(), { "error: Session switch failed: disk unavailable" })
    eq(chat.sends("go on"), { "chat.input.submit" })
  end
end

for _, startup in ipairs { true, false } do -- a session that can't be opened: another one can
  local chat = T.open { operation = "resume", session_id = "saved", request_id = "r", startup = startup }
  chat.hears { kind = "frontend.session_rejected", message = "no such session" }
  chat.shows(startup and "Startup resume failed" or "Session switch failed")
  chat.shows("no such session")
  eq(chat.sends("hello"), {})
  chat.press("escape")
  eq(chat.sends("/new"), { "switch_session" })
end

do -- a saved session: until it is read there is one line, and the input that keeps what is typed
  local function loading() return T.open { operation = "resume", session_id = "s", request_id = "r" } end
  local chat = loading()
  local function shows_only(line)
    local input = T.open({ operation = "resume", session_id = "s", request_id = "r" }).screen():gsub("%[loading session…%]", "")
    eq(chat.screen(), line .. input)
  end
  shows_only("[loading session…]")
  eq(chat.press("ctrl_c"), {})
  shows_only("[loading session…]  Press Ctrl+C twice to exit")
  chat.wait(3000)
  shows_only("[loading session…]")
  eq(chat.press("ctrl_c", "ctrl_c"), { "exit" }, "there is nothing to stop")
  eq({ loading().press("ctrl_d"), loading().sends("/quit") }, { { "exit" }, { "exit" } })

  chat = loading()
  eq(chat.widget("input").focused, true)
  chat.types("draft")
  -- Enter empties the input of the terminal, and nobody can read the prompt yet.
  eq({ chat.sends("draft"), #chat.lines() }, { {}, 0 })
  eq(chat.commands, { { kind = "set_value", key = "input", expected = "", value = "draft" } })
  chat.hears { kind = "saved_conversation", session_id = "s", messages = {} }
  eq({ chat.state.input_value, chat.commands, chat.widget("input").focused }, { "draft", {}, true })
  eq(chat.sends("draft"), { "chat.input.submit" })
end

do -- the same input goes on in the next nefor. What was typed there before belongs to this session
  local chat = T.open()
  chat.types("/new")
  chat.sends("/new")
  eq({ chat.widget("input").focused, chat.commands }, { true, {} })
  chat = T.open()
  chat.types("draft")
  local open = require("frontend.chat.opening").open
  eq(open(chat.state, "resume", "saved").input_value, "")
  chat = T.open { operation = "resume", session_id = "s", request_id = "r" }
  chat.press("h")
  eq(chat.commands, { { kind = "set_value", key = "input", expected = "", value = "h" } }, "typed before the input had the focus")
  chat = T.open { operation = "new", request_id = "r" }
  chat.types("he")
  chat.hears { kind = "sessions.session_start", session_id = "s", producer_id = "p" }
  eq({ chat.state.input_value, chat.widget("input").focused, chat.commands }, { "he", true, {} })
end

do -- a mistake of the chat with a saved session costs only the screen: the person reads why and can quit
  local broken = T.open { operation = "resume", session_id = "s", request_id = "r" }
  broken.hears { kind = "saved_conversation", session_id = "s", messages = { { kind = "chat.instruction.notice" } } }
  eq(#broken.lines(), 1)
  assert(broken.lines()[1]:find("Session switch failed: Cannot restore conversation:", 1, true), broken.lines()[1])
  broken.workflow_ends("new")
  eq({ broken.sends("hello"), broken.sends("/new"), #broken.lines() }, { {}, {}, 1 })
  eq(broken.sends("/quit"), { "exit" })
end

do -- the sessions to choose from, the last used first, each with its first prompt in one line
  local root = nefor.fs.data_root() .. "/sessions"
  nefor.fs.mkdir_p(root)
  local function save(id, ...)
    local file = assert(io.open(root .. "/" .. id .. ".jsonl", "w"))
    file:write('{"started_at":"2026-07-10T12:30:00Z"}\n')
    for _, text in ipairs { ... } do
      file:write(nefor.json.encode { payload = nefor.json.encode { body = { kind = "chat.input.submit", text = text } } }, "\n")
    end
    file:write('{"cut sh')
    file:close()
  end
  save("old", "first\nprompt", "second")
  save("long", ("😀Ж"):rep(1000))
  save("empty")
  local list_dir = nefor.fs.list_dir
  local function listing(path)
    local files = assert(list_dir(path))
    for _, file in ipairs(files) do file.modified_at = file.name == "long.jsonl" and 2 or 1 end
    return files
  end
  nefor.fs.list_dir = listing
  local chat = T.open(nil, { saved_sessions = require("frontend.chat.session_picker").new(root) })
  chat.sends("/resume")
  nefor.fs.list_dir = list_dir
  chat.shows("07-10 12:30")
  chat.shows("first prompt")
  assert(utf8.len(chat.screen()), "a long prompt is cut between two characters")
  local rows = chat.widget("popup_session_picker").child.child.children[1].children
  eq(rows[1].wrap, "ellipsis", "the terminal cuts it at the edge of the list")
  assert(#rows[1].content < 1100, "a prompt can hold whole files")
  eq(chat.press("down", "enter"), { "switch_session" })
  eq(chat.effect.request.resume, "old")
end
