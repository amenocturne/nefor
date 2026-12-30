-- The node that runs tool calls: which reply belongs to which batch, what an interruption
-- and the end of a node leave behind, and who can still read what the tools returned.
local array = nefor.json.mark_array
local outputs = require("nodes.tool_outputs").new()
local sent
local receive = require("nodes.run_tool").new(function(body) sent[#sent + 1] = body end, outputs)

local function tell(body)
  sent = {}
  receive(body)
  return sent
end

local function call(id, name) return { id = id, name = name, args = {} } end

local function run_tools(node, firing, calls, params)
  return tell { kind = "graph.node.run_tool", run_id = "run", node_id = node, firing_id = firing, context = { scope = "scope" },
    input = { calls = calls }, params = params or { tools = array { "read_file", "read_image", "lookup" },
      tool_approval_policy = { constructor = "Default" } } }
end

local function reply(ask, body)
  body.kind, body.id = "tool.result", ask.id
  return tell(body)
end

local function how(done)
  local settled = {}
  for i, result in ipairs(done.outputs[1].value.results) do settled[i] = result.id .. " " .. result.settlement.constructor end
  return table.concat(settled, ", ")
end

do -- replies come in any order
  local asked = run_tools("tools", "first", { call("a", "read_file"), call("b", "lookup") })
  assert(#asked == 2 and asked[1].args.file_continuation and not asked[2].args.file_continuation)
  assert(asked[1].invocation.tool_slot.firing_id == "first" and asked[2].invocation.tool_slot.index == 2)
  assert(#reply(asked[2], { output = "found" }) == 0)
  local done = reply(asked[1], { error = "no" })
  assert(#done == 1 and done[1].firing_id == "first" and how(done[1]) == "a Failed, b Returned")
end

do -- two lists can have calls with the same ids
  local first = run_tools("tools", "one", { call("same", "read_file") })
  local second = run_tools("tools", "two", { call("same", "read_file") })
  local other = run_tools("others", "three", { call("same", "read_file") })
  assert(reply(second[1], { output = "2" })[1].firing_id == "two")
  assert(#reply(second[1], { output = "again" }) == 0)
  -- An interruption cancels the calls of its node, and no others. One that runs has a result.
  local stopped = tell { kind = "graph.node.cancel", reason = "interrupt", run_id = "run", node_id = "tools" }
  assert(#stopped == 1 and stopped[1].kind == "tool.cancel" and stopped[1].id == first[1].id)
  local ended = reply(first[1], { output = "1" })
  assert(ended[1].firing_id == "one" and how(ended[1]) == "same Returned")
  assert(how(reply(other[1], { output = "3" })[1]) == "same Returned")
end

do -- when the node goes, what it runs is killed
  local asked = run_tools("gone", "f", { call("a", "read_file"), call("b", "read_file") })
  reply(asked[2], { output = "done" })
  local said = tell { kind = "graph.node.cancel", reason = "retired", run_id = "run", node_id = "gone" }
  assert(#said == 1 and said[1].kind == "tool.kill" and said[1].id == asked[1].id)
  assert(#reply(asked[1], { output = "late" }) == 0)
end

do -- nothing is run for a node without a list of tools, nor for arguments that aren't an object
  local refused = run_tools("tools", "f", { call("a", "read_file") }, { tool_approval_policy = { constructor = "Default" } })
  assert(#refused == 1 and refused[1].error:find("explicit list of tool names", 1, true))
  local bad = call("a", "read_file")
  bad.args = array {}
  local said = run_tools("tools", "f", { bad })
  assert(#said == 1 and how(said[1]) == "a Unanswered")
end

do -- the list names the replies; a task and the result of a workflow carry what the tools returned
  local image = { type = "media", occurrence = "image:1", media_type = "image/png" }
  assert(require("nefor.image_media").is_image_reference(image))
  local asked = run_tools("tools", "f", { call("a", "read_file"), call("b", "read_image") })
  reply(asked[1], { output = { text = "content" }, output_path = "a.output" })
  local handle = reply(asked[2], { output = image })[1].outputs[1].value
  assert(handle.results[1].output == nil)
  local function copy() return nefor.json.decode(assert(nefor.json.encode(handle))) end
  assert(outputs.of_task("run", { value = copy() }).value.results[1].output.text == "content")
  assert(outputs.of_task("another", copy()).results[1].output == nil)
  local result = { kind = "mag.run_result", run_id = "run", result = { value = copy() } }
  outputs.complete(result)
  assert(result.result.value.results[1].output_path == "a.output")
  assert(result.result.value.results[2].output.occurrence == "image:1")
end
