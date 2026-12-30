-- frontend/exec.lua: what `nefor exec` is told of the lead, and when a prompt is answered. The
-- screen that it shows and the wait for the programs are the real ones.
local chat = require("nefor.chat_protocol")
local conversation = require("nefor.conversation_protocol")
local lead = require("nefor.lead_protocol")
local provider = require("nefor.provider_protocol")
local account_usage = require("nefor.account_usage_protocol")
local exec_module = require("frontend.exec")

-- An exec whose programs have started. `frames` is what the nefor program gets, `sent` what goes
-- to the bus.
local function start()
  local frames, sent, exits, flushes = {}, {}, {}, 0
  local receive, observe
  nefor.engine.defer = function(f) f() end
  local process = { after = function() end }
  local bus = { on_event = function(_, f) observe = f end }
  nefor.process, nefor.bus = process, bus
  local submit = require("frontend.chat.commands").build { usage_ids = { "quota" }, has_provider = function() return true end }
  local commands = require("frontend.chat.state").new()
  local exec = exec_module.new {
    required_plugins = { "mag" }, selected_provider = function() return "mock" end,
    tool_readiness = {},
    shutdown = { stop = function(code) exits[#exits + 1] = code end },
  }
  local screen = require("frontend.actor").install {
    exec = exec, failed = error, chat = {
      initial_state = { kind = "text", content = "open" }, view = function(state) return state end,
      update = function(state, body, is_input)
        if is_input and body.kind == "input.submit" then
          local effects
          commands, effects = submit(body, commands)
          return state, effects
        end
        return { kind = "text", content = body.shown or "nothing" }, {}
      end,
    },
    connect = function(f)
      receive = f
      return { send = function(frame) frames[#frames + 1] = frame; return true end }
    end,
    publish = function(body) sent[#sent + 1] = body end,
    quit = function() flushes = flushes + 1 end,
  }
  local function hello(name)
    observe { origin = "step", payload = nefor.json.encode { type = "event", from = name, body = { kind = name .. ".hello" } } }
  end
  local run = { frames = frames, sent = sent, exits = exits, exec = exec, tell = function(frame) receive(frame) end }
  function run.flushes() return flushes end
  function run.popup() return commands.popup end
  function run.last() return frames[#frames] end
  function run.hears(message) screen.show(message) end
  function run.control(id, kind, text)
    receive { type = "control", request_id = id, control = { type = kind, text = text } }
  end
  -- What the lead says about itself. Its model gets `ids`, the prompts of the user.
  function run.lead(message, fields)
    fields.conversation_id = fields.conversation_id or "lead"
    screen.show(message(fields))
  end
  function run.starts() run.lead(conversation.turn_started, { turn = "t" }) end
  function run.asks(...)
    run.lead(provider.generate, { request_id = "r", messages = { { role = "user", content = "text", submission_ids = { ... } } } })
  end
  function run.answers(text)
    run.lead(provider.event, { request_id = "r", event = "completed", message = { role = "assistant", content = text, tool_calls = {} } })
  end
  function run.ends(how, more)
    more = more or {}
    run.lead(conversation.turn_ended, { turn = "t", how = how, running_workflows = more.workflows or 0,
      error = how == "Failed" and { code = "x", message = "no luck" } or nil })
  end
  function run.finished()
    local all = {}
    for _, frame in ipairs(frames) do
      if frame.type == "turn_finished" then
        all[#all + 1] = ("%s %s %s"):format(table.concat(frame.request_ids, "+"), frame.status, frame.answer or frame.error.code)
      end
    end
    return table.concat(all, ", ")
  end
  -- Ends it, and says whether anything had failed.
  function run.has_failed()
    receive { type = "shutdown" }
    exec.flushed()
    assert(run.last().type == "flushed")
    receive { type = "flush_received" }
    assert(#exits == 1 and exits[1] == 0)
    return run.last().has_failed
  end

  exec.listen()
  hello("mag")
  exec.opened("s")
  run.lead(lead.model_in_use, { provider = "mock", model = "m" })
  assert(run.last().kind == "view", "the provider isn't there yet")
  hello("mock")
  assert(run.last().type == "ready" and run.last().session_id == "s")
  return run
end

do -- what the caller asks for goes to the bus as the keys and commands of the chat do
  local run = start()
  run.control("a", "prompt", " /stop ")
  run.control("b", "steer", " café\n ")
  run.control("c", "usage")
  run.control("d", "compact")
  run.control("e", "cancel")
  local sent = run.sent
  assert(sent[1].kind == chat.submitted.kind and sent[1].text == " /stop " and sent[1].submission_id == "a")
  assert(sent[2].kind == chat.nudged.kind and sent[2].text == " café\n ")
  assert(sent[3].kind == account_usage.query.kind and sent[3].usage_ids[1] == "quota")
  assert(run.popup().usage_ids[1] == "quota")
  assert(sent[4].kind == chat.compaction_requested.kind)
  assert(sent[5].kind == chat.cancel_requested.kind)
  run.hears { kind = "test", shown = "something" }
  run.tell { type = "attach" }
  assert(run.last().type == "projection" and run.last().state.content == "something")
end

do -- The lead can read several submissions in the same turn.
  local run = start()
  run.control("z", "prompt", "first")
  run.control("a", "prompt", "second")
  run.starts()
  run.asks("a", "z")
  run.answers("Yes.")
  run.ends("Final")
  assert(run.finished() == "z+a success Yes.", run.finished())
  run.control("b", "prompt", "a different question")
  run.starts()
  run.asks("b")
  run.answers("Yes.")
  run.ends("Final")
  assert(run.finished() == "z+a success Yes., b success Yes.")
  assert(run.has_failed() == false)
end

do -- a prompt is answered when the lead has read it, and then has nothing more to do
  local run = start()
  run.control("a", "prompt", "hello")
  run.starts()
  run.asks()
  run.answers("to a workflow")
  run.ends("Final")
  assert(run.finished() == "")
  run.starts()
  run.asks("a")
  run.control("b", "prompt", "and this")
  run.lead(provider.event, { conversation_id = "another agent", request_id = "r", event = "completed",
    message = { content = "not the lead", tool_calls = {} } })
  run.answers("It runs.")
  run.ends("Final", { workflows = 1 })
  assert(run.finished() == "")
  run.starts()
  run.asks()
  run.answers("It is done.")
  run.ends("Final")
  assert(run.finished() == "a success It is done.")
  run.starts()
  run.asks("b")
  run.answers("Yes.")
  run.ends("Final")
  assert(run.finished() == "a success It is done., b success Yes.")
  assert(run.has_failed() == false)
end

do -- a turn that couldn't finish counts, also when the lead went on after that
  local run = start()
  run.control("a", "prompt", "hello")
  run.starts()
  run.control("z", "prompt", "and this")
  run.asks("a", "z")
  run.ends("Failed", { workflows = 1 })
  assert(run.finished() == "")
  run.starts()
  run.asks()
  run.answers("All is well.")
  run.ends("Final")
  assert(run.finished() == "a+z error All is well." and run.last().error.message == "no luck")
  run.control("b", "prompt", "again")
  run.starts()
  run.asks("b")
  run.answers("Fine.")
  run.ends("Final")
  assert(run.finished():find("b success Fine.", 1, true))
  assert(run.has_failed() == true)
end

do -- a cancelled turn is no failure. What the lead had not read is cancelled with it
  local run = start()
  run.control("a", "prompt", "hello")
  run.starts()
  run.asks("a")
  run.answers("Working.")
  run.control("b", "prompt", "and this")
  run.control("c", "cancel")
  assert(run.finished() == "b interrupted interrupted")
  run.ends("Cancelled")
  assert(run.finished() == "b interrupted interrupted, a interrupted Working.")
  -- Only a workflow is left. Its end begins no turn.
  run.control("d", "prompt", "start one")
  run.starts()
  run.asks("d")
  run.answers("It runs.")
  run.ends("Final", { workflows = 1 })
  run.control("e", "cancel")
  assert(run.finished():find("d interrupted It runs.", 1, true))
  assert(run.has_failed() == false)
end

do -- the lead has ended: nobody will answer
  local run = start()
  run.control("a", "prompt", "hello")
  run.lead(lead.ended, { message = "it can't be read" })
  assert(run.finished() == "a error lead_ended" and run.last().error.message == "it can't be read")
  assert(run.has_failed() == true)
end

do -- what goes wrong beside a turn is told at once, and is no failure
  local run = start()
  run.hears(chat.error_appended { title = "Tool rejected", message = "no display" })
  local told = run.frames[#run.frames]
  assert(told.type == "error" and told.title == "Tool rejected" and told.message == "no display")
  assert(run.has_failed() == false)
end

do -- a lead whose program is wrong ends before nefor is ready, and that is told
  local shown
  local opening = exec_module.new { shutdown = {} }
  opening.bind(function(frame) shown = frame end)
  opening.observe(lead.ended { message = "bad.mag" })
  assert(shown.type == "error" and shown.message == "bad.mag")
end

do -- told to stop, it stops the lead, waits until the turn is over, and then for the file
  local run = start()
  run.control("a", "prompt", "again")
  run.starts()
  run.asks("a")
  run.tell { type = "shutdown" }
  assert(run.sent[#run.sent].kind == chat.interrupt_all.kind and run.flushes() == 0)
  run.ends("Cancelled")
  assert(run.finished() == "a interrupted interrupted" and run.flushes() == 1)
  run.tell { type = "flush_received" }
  assert(#run.exits == 0)
  run.exec.flushed()
  assert(run.last().type == "flushed" and run.last().has_failed == false and #run.exits == 0)
  run.tell { type = "flush_received" }
  assert(#run.exits == 1 and run.exits[1] == 0)
end

do -- a program that it can't go on without
  local run = start()
  run.control("a", "prompt", "hello")
  run.exec.process_exit("mag", "mag stopped")
  assert(run.finished() == "a error plugin_terminated" and run.exits[1] == 1)
  -- What crashes because of that adds nothing.
  run.exec.crashed("lua_error", "nobody there")
  assert(run.finished() == "a error plugin_terminated" and #run.exits == 1)
end

do -- a crash after it was told to stop: whatever it waits for may never come
  local run = start()
  run.tell { type = "shutdown" }
  assert(run.flushes() == 1 and #run.exits == 0)
  run.exec.crashed("lua_error", "boom")
  assert(run.exits[1] == 1)
end
