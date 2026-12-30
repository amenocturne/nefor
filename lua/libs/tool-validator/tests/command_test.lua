-- What running a command means: `da` is asked, a program that knows shell commands, and its
-- exit code is the answer. And the question to the person, which the validator passes on.
local shell = require("nefor.shell")
local eq, json = require("tests.lua.eq"), nefor.json

local function has(text, part)
  if not tostring(text):find(part, 1, true) then error(("expected %q in: %s"):format(part, tostring(text)), 2) end
end

-- === da, and who asks it ===

local da, timer -- the one started last, and its time limit
local spawn_error

local function spawn(spec)
  if spawn_error then return nil, spawn_error end
  da = { command = spec.command, input = {}, exits = spec.on_exit, complains = spec.on_stderr }
  function da:write(line) self.input[#self.input + 1] = line end
  function da:close() self.input.closed = true end
  function da:kill() self.killed = true end
  return da
end
local function after(ms, callback)
  timer = { ms = ms, runs_out = callback }
  local mine = timer
  return function() mine.stopped = true end
end

local FLAGS = { ReadOnly = { "--git", "read" }, Default = { "--git", "read,add", "--ml" } }
local function build(changes)
  local options = { classifier = "/bin/da", classifier_args = FLAGS, command_fastpaths = {},
    submit = require("libs.tool-validator.local-process").submit(spawn, after, 250) }
  for name, value in pairs(changes or {}) do options[name] = value or nil end
  return require("libs.tool-validator").build(options)
end
local validator = assert(build())

-- Asks about a command, or about a program with its arguments. The answer comes when da
-- ends, and no second one is taken.
local function ask(policy, command, by)
  by = by or validator
  local asked = {}
  local judging = coroutine.create(type(command) == "table" and by.classify_argv or by.classify_command)
  local function go_on(...)
    local ok, result, reason = coroutine.resume(judging, ...)
    assert(ok, result)
    if coroutine.status(judging) == "dead" then asked.answer = { result, reason }
    else asked.stop = result(go_on) end
  end
  go_on(policy, command)
  asked.da, asked.timer = da, timer
  return asked
end

-- === What the answers mean ===

for _, case in ipairs {
  { "ReadOnly", 0, { "safe" } }, { "Default", 0, { "safe" } },
  { "ReadOnly", 1, { "unsure", "not shown to be read-only" } }, { "Default", 1, { "unsure", "not shown to be safe" } },
  { "ReadOnly", 2, { "denied", "forbidden by the command classifier" } }, { "Default", 2, { "denied", "forbidden by the command classifier" } },
} do
  local policy, code, answer = table.unpack(case)
  for command, input in pairs { ["first\n\nlast\n"] = { "first", "", "last", "", closed = true }, [{ "ls", "it's" }] = { [['ls' 'it'\''s']], closed = true } } do
    local asked = ask(policy, command)
    eq({ asked.da.command, asked.da.input }, { { "/bin/da", table.unpack(FLAGS[policy]) }, input })
    eq({ asked.answer, asked.timer.ms }, { nil, 250 })
    asked.da.exits(code)
    eq({ asked.answer, asked.timer.stopped, asked.da.killed }, { answer, true, nil })
  end
end

do -- without an answer of da there is an error, never a yes or a no
  local broken = ask("Default", "ls")
  broken.da.complains("bad flag")
  broken.da.exits(64)
  eq(broken.answer, { nil, "the command could not be classified: classifier exited with status 64: bad flag"
    .. ". Recovery: reinstall or repair the composition-managed command classifier, then retry." })

  local slow = ask("Default", "ls")
  slow.timer.runs_out()
  has(slow.answer[2], "classifier timed out")
  eq({ slow.answer[1], slow.da.killed }, { nil, true })
  slow.da.exits(0)

  spawn_error = "no such program"
  local missing = ask("Default", "ls")
  has(missing.answer[2], "no such program")
  eq(missing.answer[1], nil)
  spawn_error = nil

  for problem, case in pairs {
    ["there is no command text to classify"] = { "Default", "" }, ["unknown approval policy `Rules`"] = { "Rules", "ls" },
    ["the argument vector cannot be classified: argv is empty"] = { "Default", {} },
  } do
    eq(ask(case[1], case[2]).answer, { nil, problem })
  end
  eq(ask("Default", nil).answer, { nil, "there is no command text to classify" })
end

do -- a mistake stopping the program can't leave the workflow waiting for a verdict
  local slow = ask("Default", "ls")
  slow.da.kill = function() error("can't stop the classifier", 0) end
  local ok, err = pcall(slow.timer.runs_out)
  assert(not ok and err == "can't stop the classifier", tostring(err))
  slow.da.exits(0)
  assert(slow.answer and slow.answer[1] == nil, "the failed classifier should answer with an error")
  has(slow.answer[2], err)
end

do -- a question that is given up stops its own da only
  local first, second = ask("Default", "one"), ask("Default", "two")
  first.stop()
  eq({ first.da.killed, first.timer.stopped, second.da.killed, second.timer.stopped }, { true, true, nil, nil })
  first.da.exits(0)
  second.da.exits(0)
  second.stop()
  eq({ first.answer, second.answer, second.da.killed }, { nil, { "safe" }, nil })
end

do -- a config can say yes itself, before da is asked
  local own = build { command_fastpaths = { function(command, policy) return policy == "Default" and command == "just lint" end } }
  eq(ask("Default", "just lint", own).answer, { "safe" })
  eq({ ask("ReadOnly", "just lint", own).answer, ask("Default", "just", own).answer }, {})
end

for problem, changes in pairs { -- what a config forgot is said when it starts
  ["`classifier_args` is not defined; it maps every approval policy (ReadOnly, Default)"] = { classifier_args = false },
  ["`classifier_args` does not define the Default policy"] = { classifier_args = { ReadOnly = {} } },
  ["names unknown approval policy `Rules`"] = { classifier_args = { ReadOnly = {}, Default = {}, Rules = {} } },
  ["`classifier_args.ReadOnly` must be a list of strings"] = { classifier_args = { ReadOnly = { 1 }, Default = {} } },
  ["`command_fastpaths` is not defined; pass a list of predicates, or {} for none"] = { command_fastpaths = false },
  ["requires a non-empty `classifier` executable path"] = { classifier = false },
  ["`submit` is not defined; it runs the classifier"] = { submit = false },
} do
  local built, err = build(changes)
  eq(built, nil, problem)
  has(assert(err).message, problem)
end

-- === A program with its arguments, as a command ===

do -- a shell reads the very same arguments back, and runs nothing that is in them
  local arguments = { "my file", "it's 'quoted'", "a;b", "$(echo no)", "`id`", "$HOME", "FOO=bar", "", "x\ny", "*" }
  local output = assert(io.popen(assert(shell.quote_argv { "printf", "%s|", table.unpack(arguments) }))):read("a")
  eq(output, table.concat(arguments, "|") .. "|")
  eq(shell.quote_argv { "FOO=bar", "ls" }, "'FOO=bar' 'ls'", "that is the name of a program, not a variable")
end
for problem, argv in pairs {
  ["argv must be a list of strings"] = "ls -la", ["argv[2] must be a string"] = { "ls", 3 },
  ["argv[2] contains a NUL byte"] = { "ls", "a\0b" }, ["argv[3] must be a string"] = { "ls", "a", [4] = "b" },
} do
  eq({ shell.quote_argv(argv) }, { nil, problem })
end
eq({ shell.quote_argv { name = "ls" } }, { nil, "argv must be a list of strings" })

-- === The question to the person ===

do -- the chat gets it with all the gate said, and the validator answers nothing itself
  local sent = {}
  local function capture(payload) sent[#sent + 1] = json.decode(payload).body end
  nefor.engine.send = capture
  local function gate_says(body)
    validator.receive_msg { origin = "tool-gate", payload = json.encode { type = "event", from = "tool-gate", body = body } }
  end
  local question = { id = "call", tool = "write_file", args = { path = "a" }, reason = "not shown to be safe", approval_policy = "Default" }
  gate_says { kind = "tool.result", id = "other", tool = "write_file" }
  question.kind = "chat.tool.permission_request"
  gate_says(question)
  question.kind = "chat.tool.popup_request"
  eq(sent, { question })
end
