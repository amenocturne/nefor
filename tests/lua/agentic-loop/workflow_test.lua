-- The lead's loop: what reaches the lead and when, and how a request ends. The
-- test speaks for MAG, the conversation manager and the person.
--
-- request_ends_test.lua plays random events against the real manager, and says
-- only that every request ends once. What happens on the way is here.
local loop_factory = require("libs.agentic-loop")
local json = nefor.json

local loop, session_id
local sent = {} -- every message since `clear`

nefor.engine.send = function(payload, target)
  local message = json.decode(payload)
  message.body.target = target
  sent[#sent + 1] = message.body
end

local function eq(actual, expected, message)
  if actual ~= expected then
    error(("%s\n  expected: %s\n  actual:   %s"):format(message or "values differ", tostring(expected), tostring(actual)), 2)
  end
end

local function has(text, part)
  if type(text) ~= "string" or not text:find(part, 1, true) then
    error(("expected %q in: %s"):format(part, tostring(text)), 2)
  end
end

local function all(kind)
  local found = {}
  for _, body in ipairs(sent) do if body.kind == kind then found[#found + 1] = body end end
  return found
end
local function last(kind)
  local found = all(kind)
  return found[#found]
end
local function clear() sent = {} end

local function say(from, body)
  loop.receive_msg { origin = "step", payload = json.encode { type = "event", from = from, body = body } }
end
local function person(kind, body)
  body = body or {}
  body.kind = "chat." .. kind
  say("nefor-tui", body)
end
local function mag(kind, body)
  body.kind = "mag." .. kind
  say("mag", body)
end

-- Sends a prompt. Its text is its request's ID, unless one is given.
local function prompt(text, id) person("input.submit", { text = text, submission_id = id or text }) end

-- How each request ended, by ID; ending twice is an error.
local function ends()
  local by_id = {}
  for _, body in ipairs(all("agentic_loop.request_completed")) do
    eq(by_id[body.request_id], nil, body.request_id .. " ended twice")
    by_id[body.request_id] = body
  end
  return by_id
end

-- === The model, the conversation and the lead's program ===

local MODEL = { compaction_policy = { kind = "Disabled" }, provider = "mock", model = "small", reasoning_effort = "high",
  provider_options = { service_tier = "fast" } }

local function options_of(extra)
  local options = {
    sessions_root = "/sessions", current_session_id = function() return session_id end,
    provider = "mock", model = "small", reasoning_effort = "high", login_message = "Run /login first.",
    lead_program = { source_dir = "/config", entry = "mag/lead.mag" },
    resolve_model_snapshot = function(selection)
      local snapshot = json.decode(json.encode(MODEL))
      snapshot.provider, snapshot.model, snapshot.reasoning_effort = selection.provider, selection.model, selection.reasoning_effort
      return snapshot
    end,
  }
  for key, value in pairs(extra or {}) do options[key] = value end
  return options
end

local function fresh(options)
  session_id = "session"
  loop = assert(loop_factory.new(options_of(options)))
  clear()
end

local function loaded() mag("loaded", { in_reply_to = last("mag.load").id, hash = "sha256:lead" }) end
local function started() mag("run_started", { run_id = last("mag.execute").run_id }) end

local conversation_id
local function changed(change)
  say("conversation-manager", { kind = "conversation.projection.delta", conversation_id = conversation_id, change = change })
end

-- What the loop asked the conversation manager last, answered.
local function manager_answers(answer)
  answer.kind, answer.request_id = "conversation.context.snapshot", last("conversation.context.request").request_id
  say("conversation-manager", answer)
end

-- === Turns ===

-- The last input of the lead's program, of this kind.
local function input(constructor)
  local found = last("mag.host.input")
  if found and found.packet.value.constructor == constructor then return found end
end
local function messages(of) return of.packet.value.value.messages end
local function texts(of)
  local list = {}
  for i, message in ipairs(messages(of)) do list[i] = message.content end
  return table.concat(list, " + ")
end

-- Sends a prompt that begins a turn, and returns the turn's Begin.
local function begin(text, id)
  prompt(text, id)
  local created = last("conversation.active.set")
  if created then conversation_id = created.conversation_id end
  if last("mag.load") then loaded() end
  if last("mag.execute") then started() end
  local turn = assert(input("Begin"), "no turn began")
  clear()
  return turn
end

local function recorded(message) changed { kind = "message_completed", message = { delivery_id = message.delivery_id.value } } end

local OK = { constructor = "Settled", value = { constructor = "Ok", value = "answer" } }
local CANCELLED = { constructor = "Cancelled", value = { reason = "interrupted by user" } }
local function provider_error(message)
  return { constructor = "Settled", value = { constructor = "Error", value = {
    reason = { constructor = "ProviderError", value = { message = message } } } } }
end

-- The end of a turn comes in two halves: MAG says how, the conversation that.
local function reported(turn, how)
  mag("host.outcome", { run_id = turn.run_id, port = "turns", packet = { occurrence = turn.packet.occurrence, value = how or OK } })
end
local function closed(turn) changed { kind = "turn_completed", turn_id = turn.packet.value.value.turn_id } end

-- Ends the turn, after the conversation has recorded all it was sent.
local function finish(turn, how)
  for _, message in ipairs(messages(turn)) do recorded(message) end
  for _, other in ipairs(all("mag.host.input")) do
    if other.packet.value.constructor == "Steer" then
      for _, message in ipairs(messages(other)) do recorded(message) end
    end
  end
  closed(turn)
  reported(turn, how)
end

local function refused(of) mag("host.rejected", { in_reply_to = of.id, run_id = of.run_id, error = "refused" }) end

-- === Workflows ===

local function workflow_started(run_id, ...)
  say("lead-workflow", { kind = "workflow.started", run_id = run_id, request_ids = { ... } })
end
local function workflow_ended(run_id, body, ...)
  body.kind, body.run_id, body.request_ids = "workflow.ended", run_id, json.mark_array { ... }
  say("lead-workflow", body)
end
local function result(run_id, ...)
  workflow_ended(run_id, { for_lead = true, status = "success", output = run_id .. " output" }, ...)
end

-- === Settings ===

for name, value in pairs { resolve_model_snapshot = "x", sessions_root = "", current_session_id = false, provider = "", login_message = 1,
    compose_context = "x", saved_session = 1 } do
  local actor, problem = loop_factory.new(options_of { [name] = value })
  eq(actor, nil, name)
  eq(problem.code, "invalid_agentic_loop_config")
  has(problem.message, name)
end
for problem, program in pairs {
  ["source_dir must be"] = { entry = "a.mag" }, ["entry must be"] = { source_dir = "/a", entry = "" },
  ["module_roots must be"] = { source_dir = "/a", entry = "a.mag", module_roots = { "/a", false } },
  ["non-empty list"] = { source_dir = "/a", entry = "a.mag", module_roots = {} },
  ["cache_dir must be"] = { source_dir = "/a", entry = "a.mag", project_build = { cache_dir = "relative" } },
} do
  local actor, err = loop_factory.new(options_of { lead_program = program })
  eq(actor, nil, problem)
  has(err.message, problem)
end

-- === From the first prompt to the first turn ===

do -- the conversation and the lead's program are made with the first prompt; more prompts join it
  fresh {
    system = "You lead.",
    compose_context = function(base, opts) return base .. " Folder: " .. opts.workspace end,
    lead_program = { source_dir = "/config", entry = "mag/lead.mag", module_roots = { "/mag/lib", "/config/mag/lib" } },
  }
  prompt("first")
  local facts = {}
  for i, body in ipairs(all("conversation.fact.append")) do facts[i] = body.fact end
  eq(facts[1].kind, "created")
  eq(facts[1].provenance.surface, "lead")
  eq(facts[1].provenance.model, "small")
  conversation_id = last("conversation.active.set").conversation_id
  eq(conversation_id, facts[1].conversation_id)
  eq(facts[2].role, "system")
  eq(facts[3].chunk.data, "You lead. Folder: /sessions/session/mag/lead")
  eq(facts[4].kind, "message_completed")

  local load = last("mag.load")
  eq(load.entry, "mag/lead.mag")
  eq(load.source_dir, "/config")
  eq(json.encode(load.module_roots), json.encode { "/mag/lib", "/config/mag/lib" })
  eq(load.keep, true)
  prompt("second")
  eq(#all("mag.load"), 1)
  loaded()
  loaded()
  eq(#all("mag.execute"), 1)
  local execute = last("mag.execute")
  eq(execute.principal, "lead")
  eq(execute.run_name, "lead")
  eq(execute.conversation_id, conversation_id)
  eq(execute.kept, "sha256:lead")
  eq(execute.parent_run_id, nil)
  eq(execute.model_snapshot.provider_options.service_tier, "fast")
  started()
  local turn = input("Begin")
  eq(turn.run_id, execute.run_id)
  eq(turn.host_binding, execute.host_binding)
  eq(turn.packet.value.value.selection.model, "small")
  eq(turn.packet.value.value.selection.reasoning_effort.value, "high")
  local message = messages(turn)[1]
  eq(message.content, "first\nsecond")
  eq(message.authored_prompt.value, "first\nsecond")
  eq(message.input_cause.present, false)
  eq(json.encode(message.submission_ids), json.encode { "first", "second" })

  finish(turn)
  clear()
  prompt("third")
  eq(texts(input("Begin")), "third")
  eq(#all("mag.load") + #all("mag.execute") + #all("conversation.fact.append"), 0, "all that is there already")
end

do -- the build cache is the config's choice, and the program's folder has libraries of its own
  fresh { lead_program = { source_dir = "/config", entry = "lead.mag", project_build = { cache_dir = "/cache" } } }
  prompt("a")
  eq(last("mag.build").cache_dir, "/cache")
  eq(json.encode(last("mag.build").module_roots), json.encode { "/config/mag/lib" })
end

do -- a program that doesn't compile: the person reads why, and the next prompt tries again
  fresh()
  prompt("a")
  mag("error", { in_reply_to = "another", message = "not about this" })
  eq(ends().a, nil)
  mag("error", { in_reply_to = last("mag.load").id, message = "parse error at line 3" })
  eq(last("chat.error.append").message, "parse error at line 3")
  eq(ends().a.error.code, "lead_program_failed")
  prompt("b")
  eq(#all("mag.load"), 2)
end

do -- MAG may refuse to start it. Then only a new session helps
  fresh()
  prompt("a")
  loaded()
  mag("error", { in_reply_to = last("mag.execute").run_id, message = "refused" })
  eq(ends().a.error.code, "lead_execute_rejected")
  prompt("b")
  eq(ends().b.error.message, "Lead host has ended; open a new session")
end

do -- a prompt without words, or sent twice
  fresh()
  person("input.submit", { submission_id = "wordless", text = { "not text" } })
  eq(ends().wordless.error.code, "invalid_prompt")
  person("input.submit", {})
  eq(#sent, 1)
  begin("a")
  prompt("again", "a")
  person("steer")
  eq(last("mag.host.input"), nil)
end

-- === One turn after another ===

for _, first in ipairs { "MAG", "the conversation" } do -- the next one waits for both halves of the end
  fresh()
  local turn = begin("a")
  prompt("b")
  recorded(messages(turn)[1])
  if first == "MAG" then reported(turn) else closed(turn) end
  eq(input("Begin"), nil)
  eq(ends().a, nil)
  if first == "MAG" then closed(turn) else reported(turn) end
  eq(ends().a.status, "success")
  eq(ends().a.answer, "answer")
  eq(texts(input("Begin")), "b")
  clear()
  reported(turn)
  closed(turn)
  refused(turn)
  eq(#sent, 0, "the end of an earlier turn says nothing about this one")
end

for reason, shown in pairs { -- what the person reads when a turn fails
  ["exit 1"] = { "Agent run failed", "exit 1", false },
  ["Our servers are currently overloaded."] = { "Provider temporarily unavailable",
    "The model provider is overloaded right now. Please try again.", true },
  ["auth not connected; cannot complete turn"] = { "Login required", "Run /login first.", false },
  ["no semantic_type for arrival_id"] = { "Agent run failed", "The agent run failed before producing a usable answer.", false },
} do
  fresh()
  finish(begin("a"), provider_error(reason))
  local error = last("chat.error.append")
  eq(error.title, shown[1])
  eq(error.message, shown[2])
  eq(error.retryable, shown[3])
  eq(ends().a.error.code, "agent_error")
  eq(texts(begin("b")), "b", "the lead can go on")
end

do -- a turn can end before the conversation has anything of it: what it says it has is asked then
  fresh()
  local turn = begin("a")
  result("run")
  local steer = input("Steer")
  reported(turn, provider_error("broke"))
  local question = last("conversation.context.request")
  eq(question.view, "deliveries")
  eq(question.turn_id, turn.packet.value.value.turn_id)
  eq(ends().a, nil)
  recorded(messages(turn)[1])
  recorded(messages(steer)[1])
  manager_answers {}
  eq(ends().a.status, "error")
  eq(texts(begin("b")), "b", "what the conversation has recorded doesn't come back")
end

-- === Results of workflows ===

do -- one that comes while the lead is idle begins a turn; it isn't the person's word
  fresh()
  finish(begin("a"))
  clear()
  result("run-1")
  local message = messages(input("Begin"))[1]
  has(message.content, "run-1 output")
  eq(message.input_cause.value, "internal_async_completion")
  eq(message.authored_prompt.present, false)
  clear()
  result("run-1")
  eq(#sent, 0, "a result counts once")
end

do -- one that comes during a turn goes into it, and so does all that waits, in the order it came
  fresh()
  local turn = begin("a")
  prompt("b")
  eq(#all("mag.host.input"), 0, "a prompt waits for the next turn")
  result("run-1")
  local steer = input("Steer")
  eq(steer.packet.value.value.turn_id, turn.packet.value.value.turn_id)
  eq(steer.packet.occurrence, turn.packet.occurrence + 1)
  eq(messages(steer)[1].content, "b")
  has(messages(steer)[2].content, "run-1 output")
  prompt("c")
  eq(texts(input("Steer")), "c", "then prompts don't wait either")
  finish(turn)
  eq(input("Begin"), nil)
end

do -- many that wait are one message, and neighbours only: the order stays
  local ready = true
  fresh { resolve_provider_readiness = function() return { status = ready and "ready" or "pending" } end }
  finish(begin("seed"))
  ready = false
  clear()
  for _, text in ipairs { "h1", "h2" } do prompt(text) end
  for _, run_id in ipairs { "run-1", "run-2" } do result(run_id, "h1") end
  prompt("h3")
  eq(input("Begin"), nil)
  ready = true
  loop.provider_readiness_changed("another")
  eq(input("Begin"), nil)
  loop.provider_readiness_changed("mock")
  local waited = messages(input("Begin"))
  eq(#waited, 3)
  eq(waited[1].content, "h1\nh2")
  has(waited[2].content, "run-1 output\n\n---\n\n")
  has(waited[2].content, "run-2 output")
  eq(json.encode(waited[2].submission_ids), json.encode { "h1" })
  eq(waited[3].content, "h3")
end

-- === A word into the turn ===

do -- Esc gives the lead what waits; text of its own goes there directly
  fresh()
  local turn = begin("a")
  prompt("b")
  person("steer")
  eq(texts(input("Steer")), "b")
  person("steer", { text = "hurry" })
  eq(texts(input("Steer")), "hurry")
  finish(turn)
  eq(ends().b.status, "success")
  eq(input("Begin"), nil)
end

-- === MAG refuses an input ===

do -- what was meant for this turn begins the next one, with the number that is free again
  fresh()
  local turn = begin("a")
  prompt("b")
  person("steer")
  local steer = input("Steer")
  prompt("c")
  refused(steer)
  person("steer")
  eq(#all("mag.host.input"), 1, "the turn takes no more")
  finish({ run_id = turn.run_id, packet = turn.packet })
  local next_turn = input("Begin")
  eq(texts(next_turn), "b\nc")
  eq(next_turn.packet.occurrence, steer.packet.occurrence)
  clear()
  refused(steer)
  eq(#sent, 0)
end

do -- a stop sent after a refused input is sent again
  fresh()
  local turn = begin("a")
  result("run")
  local steer = input("Steer")
  person("interrupt")
  local cancel = input("Cancel")
  clear()
  refused(steer)
  local again = input("Cancel")
  eq(again.packet.occurrence, steer.packet.occurrence)
  eq(again.packet.value.value.turn_id, turn.packet.value.value.turn_id)
  clear()
  refused(cancel)
  eq(#sent, 0)
  refused(again)
  eq(last("chat.error.append").title, "Stop rejected")
end

for _, constructor in ipairs { "Steer", "Cancel" } do -- so is the next Begin, when the refusal comes after the turn's end
  fresh()
  local turn = begin("a")
  if constructor == "Steer" then result("run") else person("interrupt") end
  local lost = input(constructor)
  closed(turn)
  recorded(messages(turn)[1])
  reported(turn)
  if constructor == "Cancel" then prompt("b") end
  local early = input("Begin")
  eq(early.packet.occurrence, lost.packet.occurrence + 1)
  refused(lost)
  local again = input("Begin")
  eq(again.packet.occurrence, lost.packet.occurrence)
  eq(again.packet.value.value.turn_id, early.packet.value.value.turn_id)
  eq(texts(again), texts(early))
  clear()
  refused(early)
  eq(#sent, 0)
end

do -- a refused Begin fails its request, and the next prompt gets its number
  fresh()
  prompt("a")
  loaded()
  started()
  local turn = input("Begin")
  prompt("b")
  clear()
  refused(turn)
  eq(ends().a.error.code, "execute_rejected")
  eq(last("chat.error.append").title, "Lead execution rejected")
  eq(texts(input("Begin")), "b")
  eq(input("Begin").packet.occurrence, turn.packet.occurrence)
end

-- === Stopping ===

do -- a stopped turn leaves the person the next word; with `drop_queued` what waited is dropped
  fresh()
  local turn = begin("a")
  prompt("b")
  person("interrupt", { drop_queued = true, turn_id = "another turn" })
  eq(#sent, 0)
  person("interrupt", { drop_queued = true, turn_id = turn.packet.value.value.turn_id })
  eq(input("Cancel").packet.value.value.turn_id, turn.packet.value.value.turn_id)
  eq(ends().b.status, "interrupted")
  finish(turn, CANCELLED)
  eq(ends().a.status, "interrupted")
  eq(ends().a.error.code, "interrupted")
  eq(input("Begin"), nil)
  eq(last("chat.error.append"), nil)

  fresh()
  turn = begin("a")
  prompt("b")
  person("interrupt")
  finish(turn, CANCELLED)
  eq(input("Begin"), nil)
  prompt("c")
  eq(texts(input("Begin")), "b\nc", "else the lead reads it with that")
end

do -- results stay: the lead reads them with the person's next word, before it
  fresh()
  local turn = begin("a")
  for _, run_id in ipairs { "run-1", "run-2" } do result(run_id, "a") end
  person("interrupt", { drop_queued = true })
  reported(turn, CANCELLED)
  recorded(messages(turn)[1])
  closed(turn)
  eq(input("Begin"), nil)
  clear()
  prompt("b")
  local waited = messages(input("Begin"))
  has(waited[1].content, "run-1 output")
  has(waited[1].content, "run-2 output")
  eq(json.encode(waited[1].submission_ids), json.encode { "a" })
  eq(waited[2].content, "b")
end

do -- a prompt that comes between the stop and the end begins the next turn
  fresh()
  local turn = begin("a")
  person("interrupt", { drop_queued = true })
  prompt("b")
  finish(turn, CANCELLED)
  eq(texts(input("Begin")), "b")
end

do -- Esc Esc: MAG interrupts what the lead does, and the turn goes on to its end
  fresh()
  local turn = begin("a")
  prompt("b")
  person("interrupt_all")
  eq(last("mag.interrupt_run").run_id, turn.run_id)
  eq(last("mag.interrupt_run").terminate, nil, "the lead stays, to say what happened")
  eq(ends().b.status, "interrupted")
  prompt("c")
  eq(last("mag.host.input"), nil)
  finish(turn)
  eq(ends().a.status, "success")
  eq(texts(input("Begin")), "c")
end

do -- after a rewind too, and what waited belongs to the conversation that was left
  fresh()
  finish(begin("a"))
  begin("b")
  prompt("c")
  changed { kind = "rewind_committed" }
  eq(ends().c.error.code, "conversation_rewound")

  fresh()
  finish(begin("a"))
  changed { kind = "rewind_committed" }
  result("run")
  eq(input("Begin"), nil)
end

-- === When a request ends ===

do -- it lasts until its workflows have ended and the lead has read what they returned
  fresh()
  local turn = begin("a")
  eq(json.encode(turn.packet.value.value.messages[1].submission_ids), json.encode { "a" })
  workflow_started("run-1", "a")
  workflow_started("run-2", "a")
  finish(turn)
  eq(ends().a, nil)
  clear()
  result("run-1", "a")
  turn = input("Begin")
  eq(json.encode(last("agentic_loop.turn_requests").request_ids), json.encode { "a" })
  clear()
  workflow_ended("run-2", { status = "success" }, "a")
  eq(ends().a, nil)
  finish(turn, { constructor = "Settled", value = { constructor = "Ok", value = "the whole answer" } })
  eq(ends().a.answer, "the whole answer")
  eq(ends().a.session_id, "session")
  eq(#last("agentic_loop.turn_requests").request_ids, 0)
  workflow_ended("run-2", { status = "success" }, "a")
  eq(ends().a.status, "success")
end

do -- the first failure of a workflow is that of the request, unless the person stops one
  local function end_of(...)
    fresh()
    local turn = begin("a")
    for i, status in ipairs { ... } do
      workflow_started("run-" .. i, "a")
      workflow_ended("run-" .. i, { failure = { status = status, error = { code = status .. i } } }, "a")
    end
    say("lead-workflow", { kind = "workflow.completion_undeliverable", request_ids = { "a" }, error = { code = "undeliverable" } })
    finish(turn)
    return ends().a
  end
  eq(end_of("error", "error").error.code, "error1")
  eq(end_of("error", "error").answer, "answer")
  eq(end_of("error", "interrupted").status, "interrupted")
  eq(end_of().error.code, "undeliverable")
end

do -- a failed request stops the turn that works on it, and what waits for it is dropped
  fresh()
  local turn = begin("a")
  prompt("b")
  person("steer")
  prompt("c")
  local failure = { code = "approval_required", message = "nobody can approve" }
  say("nefor-tui", { kind = "agentic_loop.stop_requests", request_ids = { "b", "c" }, error = failure })
  eq(ends().c.error.code, "approval_required")
  eq(#all("agentic_loop.request_failed"), 2, "their workflows stop too")
  eq(input("Cancel").packet.value.value.turn_id, turn.packet.value.value.turn_id)
  eq(ends().b, nil, "the lead can still act on it")
  finish(turn, CANCELLED)
  eq(ends().b.error.code, "approval_required")
  result("late", "b")
  eq(texts(begin("d")), "d", "nobody waits for its results")
end

do -- a result can belong to several requests; one that was stopped doesn't wait for it
  fresh()
  finish(begin("seed"))
  workflow_started("shared", "stopped", "wanted")
  workflow_ended("other", { interrupt = true }, "stopped")
  clear()
  result("shared", "stopped", "wanted")
  eq(ends().stopped.status, "interrupted")
  eq(json.encode(messages(input("Begin"))[1].submission_ids), json.encode { "wanted" })
end

do -- when something that all need is gone, all requests fail, and workflows stop if they need it too
  fresh()
  begin("a")
  prompt("b")
  say("example-agent", { kind = "agentic_loop.capability_lost", authority = "files", message = "gone", interrupt_workflows = true })
  eq(ends().b.error.code, "capability_lost")
  eq(ends().b.error.outcome, "unknown")
  eq(#all("agentic_loop.request_failed"), 2)
  eq(sent[#sent].kind, "agentic_loop.interrupt_workflows")
end

-- === The lead's program ends, or MAG does ===

for _, first in ipairs { "the program", "the conversation" } do -- every request fails with it, and no prompt helps
  fresh()
  local turn = begin("a")
  prompt("b")
  if first == "the conversation" then closed(turn) end
  mag("run_result", { run_id = turn.run_id, status = "failed", error = "the graph broke" })
  if first == "the program" then
    eq(ends().a, nil)
    recorded(messages(turn)[1])
    manager_answers {}
  end
  for _, id in ipairs { "a", "b" } do
    eq(ends()[id].status, "error")
    eq(ends()[id].error.message, "the graph broke")
  end
  eq(last("chat.error.append").message, "the graph broke")
  eq(#all("mag.host.input") + #all("mag.execute"), 0)
  clear()
  reported(turn)
  mag("run_result", { run_id = turn.run_id, status = "failed" })
  eq(#sent, 0)
  prompt("c")
  eq(ends().c.error.code, "lead_run_ended")
end

for _, with_turn in ipairs { true, false } do
  fresh()
  prompt("a")
  loaded()
  if with_turn then started() end
  prompt("b")
  say("example-agent", { kind = "agentic_loop.mag_lost", message = "MAG is gone" })
  eq(ends().a.error.code, "mag_authority_lost")
  eq(ends().a.error.outcome, "unknown")
  eq(ends().b.error.message, "MAG is gone")
  prompt("c")
  eq(ends().c.error.code, "lead_run_ended")
end

-- === The model ===

do -- the provider has to accept another one; the turn that runs keeps its own
  fresh()
  local turn = begin("a")
  person("model.set", { provider = "other", model = "large" })
  eq(loop.model_snapshot().model, "small")
  say("other", { kind = "chat.model.set_ack", provider = "other", model = "another" })
  say("mock", { kind = "chat.model.set_ack", provider = "mock", model = "its default" })
  eq(loop.model_snapshot().model, "small", "a provider also names its model when it starts")
  say("other", { kind = "chat.model.set_ack", provider = "other", model = "large" })
  eq(loop.model_snapshot().model, "large")
  eq(loop.model_snapshot().reasoning_effort, nil, "an effort means something only to its own provider")
  eq(last("agentic_loop.model_in_use").model, "large")
  eq(last("conversation.fact.append").fact.kind, "provenance_updated")
  eq(last("conversation.fact.append").fact.provenance.model, "large")

  person("reasoning.set", { provider = "mock", effort = "stale" })
  eq(last("chat.reasoning.set_ack"), nil)
  person("reasoning.set", { provider = "other", effort = "low" })
  eq(last("chat.reasoning.set_ack").effort, "low")
  person("model.set", { provider = "other", model = "gone" })
  say("other", { kind = "chat.model.set_failed", provider = "other", model = "gone" })
  say("other", { kind = "chat.model.set_ack", provider = "other", model = "gone" })
  eq(last("mag.host.input"), nil)
  finish(turn)
  local selection = begin("b").packet.value.value.selection
  eq(selection.provider, "other")
  eq(selection.model, "large")
  eq(selection.reasoning_effort.value, "low")

  person("model.set", { provider = "other", model = "small" })
  say("other", { kind = "chat.model.set_ack", provider = "other", model = "small" })
  eq(loop.model_snapshot().reasoning_effort, "low")
end

for _, phase in ipairs { "the program", "a turn" } do -- one that can't be used fails what waits, and only that
  local problem
  fresh { resolve_model_snapshot = function() return not problem and MODEL or nil, problem end }
  workflow_started("run", "earlier")
  if phase == "a turn" then finish(begin("seed")) end
  problem = "This model is gone"
  prompt("a")
  if phase == "the program" then loaded() end
  eq(ends().a.error.code, "model_unavailable")
  eq(ends().a.error.message, problem)
  eq(last("chat.error.append").message, problem)
  eq(ends().earlier, nil)
  problem = nil
  eq(texts(begin("b")), "b")
end

for _, outcome in ipairs { "ready", "failed" } do -- a provider that is still starting: the prompt waits for it
  local provider = { status = "pending" }
  fresh { resolve_provider_readiness = function(name) return name == "mock" and provider end }
  prompt("a")
  loaded()
  eq(last("mag.execute"), nil)
  provider = { status = outcome, message = "no such account" }
  loop.provider_readiness_changed("mock")
  if outcome == "ready" then
    started()
    eq(texts(input("Begin")), "a")
  else
    eq(ends().a.error.code, "provider_unavailable")
    eq(last("chat.error.append").message, "no such account")
    eq(last("mag.execute"), nil)
  end
end

-- === /compact ===

local CONTEXT = { safe_history_cutoff = 1, history_length = 2, watermark = 123, history_id = "head", policy_state = { epoch_id = "epoch" } }
local function compact(id) person("compaction.request", { trigger = "manual", submission_id = id }) end

for _, how in ipairs { "completed", "failed" } do -- how much is compacted is asked first; prompts wait until it is over
  fresh()
  finish(begin("a"))
  clear()
  compact("c")
  manager_answers { context = CONTEXT }
  local request = last("conversation.context.compact.request")
  eq(request.history_cutoff, 1)
  eq(request.context_watermark, 123)
  eq(request.history_id, "head")
  eq(request.epoch_id, "epoch")
  eq(request.model, "small")
  eq(loop.is_ready(), false)
  prompt("b")
  eq(input("Begin"), nil)
  compact("again")
  eq(last("chat.compaction.failed").message, "conversation context operation is already in progress")
  eq(last("chat.compaction.failed").submission_id, "again")
  changed { kind = "context_compaction_" .. how, request_id = "another" }
  eq(input("Begin"), nil)
  changed { kind = "context_compaction_" .. how, request_id = request.request_id }
  eq(loop.is_ready(), true)
  eq(texts(input("Begin")), "b")
  eq(#all("chat.compaction.failed"), 1, "the conversation tells the rest")
end

do -- when it can't, the person reads why, and goes on
  fresh()
  local function refusal() return last("chat.compaction.failed").message end
  compact("c")
  eq(refusal(), "nothing to compact")
  local turn = begin("a")
  compact("c")
  eq(refusal(), "cannot compact context while a lead turn is running")
  finish(turn)
  compact("c")
  manager_answers { context = { safe_history_cutoff = 0, history_length = 2 } }
  eq(refusal(), "canonical context is unavailable or has no safe compaction prefix")
  compact("c")
  manager_answers { context = CONTEXT }
  say("conversation-manager", { kind = "conversation.fact.rejected", code = "stale_context_watermark",
    event_id = "compaction:" .. last("conversation.context.compact.request").request_id .. ":requested" })
  has(refusal(), "stale_context_watermark")
  eq(loop.is_ready(), true)
end

-- === A saved session ===

local function session_start(id) say("sessions", { kind = "sessions.session_start", session_id = id }) end

do -- what is sent while it opens waits, in order, and the model is that of its last turn
  fresh { saved_session = "session" }
  prompt("a")
  loop.submit("b", { submission_id = "b" })
  session_start("another")
  eq(#sent, 0)
  eq(loop.is_ready(), false)
  session_start("session")
  session_start("session")
  eq(#sent, 1)
  eq(last("conversation.context.request").scope, "active_lead")
  prompt("c")
  manager_answers { conversation_id = "saved", last_generation = { provider = "other", model = "large" } }
  eq(loop.is_ready(), true)
  eq(last("chat.model.set_ack").selection_origin, "session_history")
  eq(last("chat.model.set_ack").session_id, "session")
  eq(last("agentic_loop.model_in_use").model, "large")
  eq(last("conversation.fact.append"), nil, "it has its conversation")
  loaded()
  eq(last("mag.execute").conversation_id, "saved")
  started()
  local turn = input("Begin")
  eq(texts(turn), "a\nb\nc")
  eq(turn.packet.value.value.selection.model, "large")
  eq(turn.packet.value.value.selection.reasoning_effort.present, false)
end

do -- what the person chose when they started nefor counts more
  fresh { saved_session = "session", resume_overrides = { model = "chosen" } }
  session_start("session")
  manager_answers { conversation_id = "saved", last_generation = { provider = "other", model = "large", reasoning_effort = "low" } }
  eq(loop.model_snapshot().provider, "other")
  eq(loop.model_snapshot().model, "chosen")
  eq(loop.model_snapshot().reasoning_effort, "low")
  fresh { saved_session = "session", resume_overrides = { provider = "mock" } }
  session_start("session")
  manager_answers { conversation_id = "saved", last_generation = { provider = "other", model = "large", reasoning_effort = "low" } }
  eq(loop.model_snapshot().reasoning_effort, "high")
end

do -- one without a conversation gets a new one
  fresh { saved_session = "session" }
  session_start("session")
  manager_answers { found = false }
  eq(last("conversation.fact.append").fact.kind, "created")
  eq(loop.is_ready(), true)
end

do -- one that can't be read: what was sent for it ends, and nothing begins
  fresh { saved_session = "session" }
  prompt("stopped")
  person("interrupt_all")
  prompt("a")
  eq(#sent, 0, "nobody could show it yet")
  say("sessions", { kind = "sessions.transition_failed", session_id = "session", message = "read failed" })
  eq(ends().stopped.status, "interrupted")
  eq(ends().a.status, "interrupted")
  prompt("b")
  eq(ends().b.status, "interrupted")
  eq(#sent, 3)
end
