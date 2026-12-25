-- Before the restart: runs one workflow to its end, and starts one that does not end. After it:
-- asks for the state of both, once the person says so.
local mock = require("libs.mock-provider")

local finished = [[
import nefor.{ShellScriptParams, Timeout, compile_graph, node_named, rename, script, *>}
import nefor.graph.{}
let first_step = script("runtime-warmup", ShellScriptParams {script: "true", cwd: ".", timeout: Timeout.Seconds(3)})
let second = script("runtime-warmup-check", ShellScriptParams {script: "true", cwd: ".", timeout: Timeout.Seconds(3)})
let pair = first_step *> second
// Declare the two actual shell actors as one authored leaf, with no logical children.
let warmup = assoc(pair, "nodes", [nefor.graph.logical_node(["setup"], nefor.graph.actor_ids(pair.actors))])
let prepare = rename("prepare-label", warmup)
let produce = rename("publish-label", script("runtime-output", ShellScriptParams {
  script: "printf 'terminal-witness-body'",
  cwd: ".",
  timeout: Timeout.Seconds(3),
}))
compile_graph(node_named("workflow-label", prepare *> produce))
]]

local unfinished = [[
import nefor.{ShellScriptParams, Timeout, compile_graph, script}
compile_graph(script("hold", ShellScriptParams {
  script: "sleep 90; printf 'unfinished-witness-body'",
  cwd: ".",
  timeout: Timeout.Seconds(100),
}))
]]

-- With an id of its own: after the restart the mock counts its calls from one again.
local function status_of(run, id)
  return mock.tool_calls { { id = id, name = "mag-status", arguments = { run_id = run } } }
end

-- The last prompt, the results of the tools since then, and the late result of a workflow.
local function read(messages)
  local prompt, results, late = nil, {}, nil
  for _, message in ipairs(messages) do
    if message.role == "tool" then
      results[#results + 1] = nefor.json.decode(message.content)
    elseif message.role == "user" and message.content:find("[mag_run(", 1, true) then
      late = message.content
    elseif message.role == "user" then
      prompt, results, late = message.content, {}, nil
    end
  end
  return prompt, results, late
end

local answers = {}

answers["Run terminal witness"] = function(results, late)
  if #results == 0 then
    return mock.tool_call("mag-apply", { file = "terminal-witness.mag", content = finished })
  end
  local applied = results[1]
  if applied.status == "executing" and not late then return mock.text("terminal witness submitted") end
  assert(not late or late:find("run_id=" .. applied.run_id .. ") result]", 1, true))
  if #results == 1 then return status_of(applied.run_id, "live") end
  local file = assert(io.open("handle.json", "w"))
  assert(file:write(nefor.json.encode(results[2])))
  assert(file:close())
  return mock.text("terminal witness queried")
end

answers["Start unfinished witness"] = function(results)
  if #results == 0 then
    return mock.tool_call("mag-apply", { file = "unfinished-witness.mag", content = unfinished })
  end
  return mock.text("unfinished witness submitted")
end

local function after_the_restart(results)
  local run = assert(os.getenv("NEFOR_WITNESS_RUN"))
  local sibling = assert(os.getenv("NEFOR_WITNESS_SIBLING"))
  if #results == 0 then return status_of(run, "reopened") end
  local done = results[1]
  assert(done.run_id == run and done.active == false)
  assert(done.run.run_name == "terminal-witness" and done.run.terminal_status == "completed")
  assert(not done.run.nodes and not done.run.result and not done.run.error)
  local logical = done.run.logical_nodes
  assert(#logical == 3)
  for i, expected in ipairs {
    { "workflow-label", 2 }, { "workflow-label/prepare-label", 2 }, { "workflow-label/publish-label", 1 },
  } do
    assert(table.concat(logical[i].path, "/") == expected[1])
    assert(logical[i].status == "done" and logical[i].display_count == expected[2])
  end
  if #results == 1 then return status_of(sibling, "sibling") end
  local absent = results[2]
  assert(#results == 2 and absent.run_id == sibling)
  assert(absent.active == false and absent.status == "run_unknown" and not absent.run)
  assert(io.open("fresh-status-checked", "w")):close()
  return mock.text("fresh private status checked")
end

if os.getenv("NEFOR_FLOW_REOPEN") == "1" then
  answers = { ["Query reopened workflow status"] = after_the_restart }
end

return { respond = function(request)
  local prompt, results, late = read(request.messages)
  local answer = answers[prompt]
  if not answer then
    assert(io.open("unexpected-generation", "w")):close()
    error("nobody asked for " .. tostring(prompt))
  end
  return answer(results, late)
end }
