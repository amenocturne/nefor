-- An error in the Lua code of a node, in each of the functions that its module can have. The run
-- of that node fails and says which step it was. Other nodes don't notice.
local sent = {}

-- A node that raises where its config says so.
local function raise_if(node, place)
  if node.config.bug == place then error("no such thing in " .. place, 0) end
end

local receive = require("nodes.ports") {
  name = "buggy",
  outputs = { "Out" },
  open = function(node) raise_if(node, "open") end,
  input = {
    In = function(node)
      raise_if(node, "input")
      return node.config.asks and { ask = {} } or { Out = "answer" }
    end,
  },
  hears = {
    news = function(node)
      raise_if(node, "hears")
      if #node.waiting > 0 then return { Out = "heard" } end
    end,
  },
  cancel = function(node) raise_if(node, "cancel") end,
  close = function(node)
    raise_if(node, "close")
    return { { kind = "closed", node_id = node.node_id } }
  end,
}.new(function(body) sent[#sent + 1] = body end, {})

local firings = 0
local function fire(run, config)
  firings = firings + 1
  return { kind = "graph.node.buggy", run_id = run, node_id = "agent.step", firing_id = "firing:" .. firings,
    context = { session_id = "session" }, params = config, input = { constructor = "In", value = "x" } }
end
local function cancel(run, reason) return { kind = "graph.node.cancel", run_id = run, node_id = "agent.step", reason = reason } end

-- What the module says to a message, and what it raised.
local function tell(message)
  sent = {}
  local ok, raised = pcall(receive, message)
  return sent, not ok and raised or nil
end

local function assert_fails(run, place, said, raised)
  assert(#said == 1 and said[1].kind == "graph.node.done" and said[1].run_id == run, place)
  assert(said[1].error == ('step "agent.step" has a bug in its Lua code: no such thing in %s'):format(place), said[1].error)
  -- The log and the person hear of it too.
  assert(raised == "no such thing in " .. place, tostring(raised))
end

for _, place in ipairs { "open", "input" } do
  assert_fails(place, place, tell(fire(place, { bug = place })))
end

-- Two agents wait for the same news, and one of them has the bug.
tell(fire("good", { asks = true }))
tell(fire("hears", { asks = true, bug = "hears" }))
local said, raised = tell { kind = "news" }
if said[1].run_id == "hears" then said[1], said[2] = said[2], said[1] end
assert(said[1].run_id == "good" and said[1].outputs[1].value == "heard")
assert_fails("hears", "hears", { said[2] }, raised)
assert(#tell { kind = "news" } == 0, "a node with a bug does nothing more")

tell(fire("cancel", { asks = true, bug = "cancel" }))
assert_fails("cancel", "cancel", tell(cancel("cancel", "interrupt")))

-- A node that nobody waits for has no answer to fail. Its next one fails.
tell(fire("idle", { bug = "cancel" }))
said, raised = tell(cancel("idle", "interrupt"))
assert(#said == 0 and raised == "no such thing in cancel")
said, raised = tell(fire("idle", { bug = "cancel" }))
assert(#said == 1 and said[1].error:find("no such thing in cancel", 1, true) and not raised)

-- A node with a bug still ends what it has begun, and after that nobody waits for it.
said = tell(cancel("hears", "retired"))
assert(#said == 1 and said[1].kind == "closed")
tell(fire("close", { asks = true, bug = "close" }))
said, raised = tell(cancel("close", "retired"))
assert(#said == 0 and raised == "no such thing in close")
assert(#tell { kind = "news" } == 0)

print("mag-kernel node_bug_test: all assertions passed")
