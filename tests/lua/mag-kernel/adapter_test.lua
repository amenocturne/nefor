local adapter = require("nodes.adapter")
local function project(kind, value, root)
  local answer
  local receive = adapter.new(function(body)
    assert(not answer and body.firing_id == "first" and body.outputs[1].wire == "nefor.turn.Projection")
    answer = body.outputs[1].value.messages
  end, require("nodes.tool_outputs").new(), require("libs.model-context").new { result_bytes = 32 * 1024, round_bytes = 96 * 1024 })
  receive { kind = "graph.node.adapter", run_id = "run", node_id = "entry", firing_id = "first",
    params = { schema = { version = 2, root = root } }, input = { constructor = kind, value = value } }
  for _, message in ipairs(answer) do assert(message.role == "user") end
  return answer
end
local task = { kind = "named", name = "Task", body = { kind = "record",
  fields = { { name = "prompt", schema = { kind = "string" } } } } }
local result = { kind = "adt", name = "Result" }
local product = { kind = "product", components = { task, result, result } }
local inputs = { { prompt = "coordinate" }, { constructor = "Ok", value = "done" },
  { constructor = "Error", value = { error = "blocked" } } }
local whole = project("Task", inputs, product)
assert(#whole == 1 and #whole[1].content.mag_type.root.components == 3 and whole[1].content.mag_type.root.kind == "product" and whole[1].content.value[2].value == "done")
assert(project("Prompt", { content = "exact" })[1].content == "exact")
assert(project("Task", "found it", { kind = "string" })[1].content.value == "found it")
local turn = dofile(_repo_root .. "/tests/lua/mag-kernel/turn_fixture.lua")
local t = turn { provider = "mock", tools = {} }
t.fire("start", "Messages", { messages = whole })
assert(#t.requests == 1 and t.requests[1].input == nil)
local view = assert(t.reader:context("worker", { provider = "mock", model = "offline" }))
assert(#view.messages == 1 and view.messages[1].content.value[2].value == "done")
local overhead = #nefor.json.encode({ value = { prompt = "" }, mag_type = { version = 2, root = task } })
for size = 32767, 32769 do
  local original = { prompt = string.rep("x", size - overhead) }
  local out = project("Task", original, task)[1].content
  if size <= 32768 then assert(out.value.prompt == original.prompt)
  else assert(#out <= 32768 and out:find("output truncated", 1, true)) end
  assert(#original.prompt == size - overhead)
end
