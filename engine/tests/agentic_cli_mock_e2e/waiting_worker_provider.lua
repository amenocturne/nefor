local mock = require("libs.mock-provider")
local outer = [=[
import nefor.{>>>, AgentConfig, AuthoredModel, ResolvedModel, TextAnswer, Toolset, ToolApprovalPolicy, WorkerConfig, WorkflowStart, agent, compile_graph, disabled_compaction, no_reasoning_effort, source}
let model = ResolvedModel {provider: "mock-plugin", model: "mock-model", reasoning_effort: no_reasoning_effort, compaction_policy: disabled_compaction}
let resolve: fn(ResolvedModel) -> AuthoredModel = |m| => AuthoredModel.ResolvedModel(m)
let worker = agent<ResolvedModel, String, TextAnswer>("worker", resolve, WorkerConfig<ResolvedModel> {
  workflow_start: WorkflowStart.Tool("mag-apply"),
  agent: AgentConfig<ResolvedModel> {
    model: model, system: "WAITING_CHILD_WORKER", toolset: Toolset {policy: ToolApprovalPolicy.Default, tools: ["mag-apply"]},
  },
})
compile_graph(source("task", "Dispatch a child") >>> worker)
]=]
local marker = assert(os.getenv("HOME")) .. "/release-child"
local child = ([=[
import nefor.{ShellScriptParams, Timeout, compile_graph, script}
compile_graph(script("child", ShellScriptParams {
  script: "while [ ! -f '%s' ]; do sleep 0.05; done; printf child-private-result",
  cwd: ".", timeout: Timeout.Seconds(18),
}))
]=]):format(marker)

mock.serve {respond = function(request)
  local message = request.messages[#request.messages]
  local text = type(message.content) == "string" and message.content or nefor.json.encode(message.content)
  if request.system:find("WAITING_CHILD_WORKER", 1, true) then
    if message.role == "tool" then
      assert(message.name == "mag-apply", text)
      if message.error or text:find("[tool error]", 1, true) == 1 then
        return mock.error("Child mag-apply failed: " .. (message.error or text))
      end
      local started, err = nefor.json.decode(text)
      assert(started and started.status == "executing", err or text)
      return mock.text("Provisional answer.")
    end
    if text:find("[mag_run(", 1, true) then
      assert(message.role == "user" and text:find("child-private-result", 1, true))
      return mock.text("Worker finished.")
    end
    return mock.tool_call("mag-apply", {file = "child.mag", content = child})
  end
  assert(not text:find("child-private-result", 1, true))
  assert(not text:find("Provisional answer.", 1, true))
  if text:find("Worker finished.", 1, true) then return mock.text("Lead received final answer.") end
  if message.role == "tool" then return mock.text("Lead dispatched worker.") end
  if text:find("WAITING_WORKER_PROBE", 1, true) then
    return mock.tool_call("mag-apply", {file = "outer.mag", content = outer})
  end
  return mock.error("Unexpected lead continuation")
end}
