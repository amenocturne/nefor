local mock = require("libs.mock-provider")
local outer = [=[
import nefor.{>>>, AgentConfig, AuthoredModel, ResolvedModel, TextAnswer, Toolset, ToolApprovalPolicy, WorkerConfig, WorkflowStart, agent, compile_graph, disabled_compaction, no_reasoning_effort, source}
let model = ResolvedModel {provider: "mock-plugin", model: "mock-model", reasoning_effort: no_reasoning_effort, compaction_policy: disabled_compaction}
let resolve: fn(ResolvedModel) -> AuthoredModel = |m| => AuthoredModel.ResolvedModel(m)
let worker = agent<ResolvedModel, String, TextAnswer>("worker", resolve, WorkerConfig<ResolvedModel> {
  workflow_start: WorkflowStart.Tool("mag-apply"),
  agent: AgentConfig<ResolvedModel> {
    model: model, system: "DEFERRED_CHILD_WORKER", toolset: Toolset {policy: ToolApprovalPolicy.Default, tools: ["mag-apply"]},
  },
})
compile_graph(source("task", "Wait for the child") >>> worker)
]=]
local raw = "child-start:" .. string.rep("⛰é🙂", 5000) .. ":child-end"
local child = ([=[
import nefor.{*>, ShellScriptParams, TextAnswer, Timeout, compile_graph, script, source}
let wait = script("wait", ShellScriptParams {script: "sleep 4", cwd: ".", timeout: Timeout.Seconds(15)})
compile_graph(wait *> source("child-body", ("%s": TextAnswer)))
]=]):format(raw)
local function respond(request)
  local message = request.messages[#request.messages]
  local text = type(message.content) == "string" and message.content or nefor.json.encode(message.content)
  if request.system:find("DEFERRED_CHILD_WORKER", 1, true) then
    if message.role == "tool" then
      if message.name ~= "mag-apply" or not text:find("executing", 1, true) then
        return mock.error("Expected the child async acknowledgement: " .. text:sub(1, 350))
      end
      -- Let the child terminal enter the worker inbox before publishing a candidate.
      return mock.text("Unpublished candidate", {delay_ms = 2500})
    elseif text:find("[mag_run(", 1, true) then
      if not text:find("[output truncated: original ", 1, true)
          or not text:find("Full output is unavailable", 1, true) or not text:find(":child-end", 1, true) then
        return mock.text("Worker received an invalid child preview.")
      end
      return mock.text("Worker consumed deferred child.")
    end
    return mock.tool_call("mag-apply", {file = "child.mag", content = child})
  end
  if message.role == "tool" then return mock.text("Lead dispatched worker.") end
  if text:find("Worker consumed deferred child.", 1, true) then return mock.text("Deferred child verified.") end
  if text:find("DEFERRED_WORKER_PROBE", 1, true) then
    return mock.tool_call("mag-apply", {file = "outer.mag", content = outer})
  end
  return mock.text("Lead saw the worker finish.")
end
mock.serve {respond = respond}
