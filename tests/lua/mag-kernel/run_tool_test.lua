-- The node that runs tool calls: which reply belongs to which batch, what an interruption
-- and the end of a node leave behind, and who can still read what the tools returned.
local array, null = nefor.json.mark_array, nefor.json.decode("null")
local outputs = require("nodes.tool_outputs").new()
local sent
local receive = require("nodes.run_tool").new(function(body) sent[#sent + 1] = body end, outputs)

local function tell(body)
  sent = {}
  receive(body)
  return sent
end

local function call(id, name, conversation)
  return { id = id, name = name, args = {}, caller = conversation and { constructor = "Model", value = {
    actor_id = conversation .. ".llm", conversation_id = conversation, turn_id = "turn", provider = "mock", model = "test",
    cancel_group = "group:" .. conversation, request_local_tools = array {} } } or { constructor = "Graph", value = null } }
end

local function run_tools(node, firing, calls, params)
  return tell { kind = "graph.node.run_tool", run_id = "run", node_id = node, firing_id = firing, context = { scope = "scope" },
    input = { calls = calls }, params = params or { tools = array { "read_file", "read_image", "start" },
      tool_approval_policy = { constructor = "Default" }, workflow_start_tool = "start", workflow_results = "later" } }
end

local function reply(ask, body)
  body.kind, body.id = "tool.result", ask.id
  return tell(body)
end

local function how(done)
  local settled = {}
  for i, result in ipairs(done.output.value.results) do settled[i] = result.id .. " " .. result.settlement.constructor end
  return table.concat(settled, ", ")
end

do -- a graph's own calls; replies come in any order, and a started workflow answers later
  local asked = run_tools("tools", "first", { call("a", "read_file"), call("b", "start") })
  assert(#asked == 2 and asked[1].args.file_continuation and asked[2].invocation.deferred_input == "later")
  assert(asked[1].invocation.tool_slot.firing_id == "first" and asked[2].invocation.tool_slot.index == 2)
  assert(#reply(asked[2], { completion_delivery = "async" }) == 0)
  local done = reply(asked[1], { error = "no" })
  assert(#done == 1 and done[1].firing_id == "first" and how(done[1]) == "a Failed, b Started")
end

do -- providers number their calls again in every answer, so two batches can have the same ids
  local first = run_tools("tools", "one", { call("same", "read_file", "one") })
  local second = run_tools("tools", "two", { call("same", "read_file", "two") })
  local other = run_tools("others", "three", { call("same", "read_file", "three") })
  assert(reply(second[1], { output = "2" })[1].firing_id == "two")
  assert(#reply(second[1], { output = "again" }) == 0)
  -- An interruption ends the calls of its node with an answer, and no others.
  local stopped = tell { kind = "graph.node.cancel", reason = "interrupt", run_id = "run", node_id = "tools" }
  assert(#stopped == 2 and stopped[1].kind == "tool.cancel" and stopped[1].id == first[1].id)
  assert(stopped[2].firing_id == "one" and how(stopped[2]) == "same Interrupted")
  assert(how(reply(other[1], { output = "3" })[1]) == "same Returned")
end

do -- a turn stops its own calls; the ones that are done keep their results
  local asked = run_tools("tools", "f", { call("a", "read_file", "one"), call("b", "read_file", "one") })
  reply(asked[1], { output = "done" })
  assert(#tell { kind = "mag.cancel_batch", cancel_group = "group:other" } == 0)
  local stopped = tell { kind = "mag.cancel_batch", cancel_group = "group:one", reason = "stop" }
  assert(#stopped == 2 and stopped[1].id == asked[2].id and how(stopped[2]) == "a Returned, b Interrupted")
end

do -- when the node goes, the inspector hears of the results that nobody will read
  local asked = run_tools("gone", "f", { call("a", "read_file"), call("b", "read_file") })
  reply(asked[2], { output = "done" })
  local said = tell { kind = "graph.node.cancel", reason = "retired", run_id = "run", node_id = "gone" }
  assert(#said == 2 and said[1].kind == "tool.cancel" and said[1].id == asked[1].id)
  local unused = said[2].diagnostic
  assert(unused.reason == "incomplete_batch_killed" and #unused.slots == 1 and unused.slots[1].id == "b")
  assert(#reply(asked[1], { output = "late" }) == 0)
end

do -- when only the model goes, the tools finish
  local asked = run_tools("tools", "f", { call("a", "read_file", "one") })
  assert(#tell { kind = "graph.node.cancel", reason = "retired", run_id = "run", node_id = "one.llm" } == 0)
  local said = reply(asked[1], { output = "done" })
  assert(#said == 2 and said[1].diagnostic.reason == "feedback_target_dead" and how(said[2]) == "a Returned")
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
  assert(require("libs.model-context").is_image_reference(image))
  local asked = run_tools("tools", "f", { call("a", "read_file"), call("b", "read_image") })
  reply(asked[1], { output = { text = "content" }, output_path = "a.output" })
  local handle = reply(asked[2], { output = image })[1].output.value
  assert(handle.results[1].output == nil)
  local function copy() return nefor.json.decode(nefor.json.encode(handle)) end
  assert(outputs.of_task("run", { value = copy() }).value.results[1].output.text == "content")
  assert(outputs.of_task("another", copy()).results[1].output == nil)
  local result = { kind = "mag.run_result", run_id = "run", result = { value = copy() } }
  outputs.complete(result)
  assert(result.result.value.results[1].output_path == "a.output")
  local reference = result.image_references[1]
  assert(#result.image_references == 1 and reference.tool_call_id == "b" and reference.capability_id == asked[2].id)
  assert(table.concat(reference.path, ".") == "value.results.2.output")
end
