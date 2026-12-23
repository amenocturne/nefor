-- The classifier runs as one child per judgment: its exit status
-- is the verdict, the caller's timeout kills it, and cancelling one judgment
-- kills only that job.
local adapter = require("libs.tool-validator.local-process")

local children, timers = {}, {}
local process = {
  spawn = function(spec)
    local child = { spec = spec, killed = false }
    child.lines = {}
    function child:write(line)
      self.lines[#self.lines + 1] = line
      return true
    end
    function child:close() self.closed = true end
    function child:kill() self.killed = true end
    children[#children + 1] = child
    return child
  end,
  after = function(ms, callback)
    local timer = { ms = ms, callback = callback, stopped = false }
    timers[#timers + 1] = timer
    return function() timer.stopped = true end
  end,
}
local submit = adapter.submit(function(opts) return process.spawn(opts) end, process.after, 250)

-- Start one judgment the way the approval task does: resume the coroutine,
-- call the yielded starter with a completion callback, keep its canceller.
local function start(command)
  local result = {}
  local task = coroutine.create(function() return submit({ "da", "--policy" }, command) end)
  local ok, starter = coroutine.resume(task)
  assert(ok and type(starter) == "function", tostring(starter))
  result.cancel = starter(function(outcome, detail)
    assert(result.outcome == nil and result.detail == nil, "a judgment settles once")
    result.outcome, result.detail, result.settled = outcome, detail, true
  end)
  result.child, result.timer = children[#children], timers[#timers]
  return result
end

-- Exit status selects the verdict; the command is the classifier's stdin.
for code, expected in pairs({ [0] = "safe", [1] = "unsure", [2] = "denied" }) do
  local judgment = start("ls " .. code)
  assert(judgment.child.spec.command[1] == "da" and judgment.child.spec.command[2] == "--policy")
  assert(judgment.child.closed and judgment.child.lines[1] == "ls " .. code)
  assert(judgment.timer.ms == 250)
  judgment.child.spec.on_exit(code)
  assert(judgment.outcome == expected and judgment.detail == nil, expected)
  assert(judgment.timer.stopped and not judgment.child.killed)
end

-- Any other status is an error carrying the classifier's stderr.
local broken = start("first\n\nlast")
assert(table.concat(broken.child.lines, "\n") == "first\n\nlast")
broken.child.spec.on_stderr("bad policy")
broken.child.spec.on_exit(3)
assert(broken.outcome == nil and broken.detail:find("status 3", 1, true)
  and broken.detail:find("bad policy", 1, true), tostring(broken.detail))

-- The caller's timeout kills the job and settles once; a late exit is ignored.
local slow = start("sleep 100")
slow.timer.callback()
assert(slow.child.killed and slow.outcome == nil and slow.detail == "classifier timed out")
slow.child.spec.on_exit(0)
assert(slow.detail == "classifier timed out")

-- Concurrent judgments are independent: cancelling one kills only its job.
local first, second = start("echo first"), start("echo second")
first.cancel()
assert(first.child.killed and first.timer.stopped and not first.settled)
assert(not second.child.killed and not second.timer.stopped)
first.child.spec.on_exit(0)
assert(not first.settled, "a cancelled judgment reports nothing")
second.child.spec.on_exit(0)
assert(second.outcome == "safe")
second.cancel()
assert(not second.child.killed, "cancelling a settled judgment kills nothing")

-- A spawn failure settles the judgment with the error.
process.spawn = function() return nil, "no such classifier" end
local missing = start("ls")
assert(missing.outcome == nil and missing.detail:find("no such classifier", 1, true))
