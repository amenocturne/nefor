local mock = require("libs.mock-provider")
local outer = [=[
import nefor.{>>>, AgentConfig, AuthoredModel, ResolvedModel, TextAnswer, Toolset, ToolApprovalPolicy, WorkerConfig, WorkflowStart, agent, compile_graph, disabled_compaction, no_reasoning_effort, source}
let model = ResolvedModel {provider: "mock-plugin", model: "mock-model", reasoning_effort: no_reasoning_effort, compaction_policy: disabled_compaction}
let resolve: fn(ResolvedModel) -> AuthoredModel = |m| => AuthoredModel.ResolvedModel(m)
let worker = agent<ResolvedModel, String, TextAnswer>("worker", resolve, WorkerConfig<ResolvedModel> {
  workflow_start: WorkflowStart.Tool("mag-apply"),
  agent: AgentConfig<ResolvedModel> {
    model: model, system: "DETACHED_CHILD_WORKER", toolset: Toolset {policy: ToolApprovalPolicy.Default, tools: ["mag-apply"]},
  },
})
compile_graph(source("task", "Dispatch a child and finish") >>> worker)
]=]
local marker = assert(os.getenv("HOME")) .. "/release-child"
local child = ([=[
import nefor.{ShellScriptParams, Timeout, compile_graph, script}
compile_graph(script("detached-child", ShellScriptParams {
  script: "while [ ! -f '%s' ]; do sleep 0.05; done; printf detached-private-result",
  cwd: ".", timeout: Timeout.Seconds(18),
}))
]=]):format(marker)

mock.serve {respond = function(request)
  local message = request.messages[#request.messages]
  local text = type(message.content) == "string" and message.content or nefor.json.encode(message.content)
  if text:find("detached-private-result", 1, true) then
    return mock.error("Detached result reached an unrelated provider turn")
  end
  if request.system:find("DETACHED_CHILD_WORKER", 1, true) then
    if message.role ~= "tool" then
      return mock.tool_call("mag-apply", {file = "child.mag", content = child})
    end
    if not text:find("executing", 1, true) then return mock.error("Expected child async ack") end
    return mock.text("Detached worker finished.")
  end
  if message.role == "tool" then return mock.text("Lead dispatched worker.") end
  if text:find("Detached worker finished.", 1, true) then
    -- Only the lead's continuation on the terminal worker result can release the child.
    assert(io.open(marker, "w")):close()
    return mock.text("Lead continuation survived.")
  end
  if text:find("DETACHED_WORKER_PROBE", 1, true) then
    return mock.tool_call("mag-apply", {file = "outer.mag", content = outer})
  end
  return mock.error("Unexpected lead continuation")
end}
