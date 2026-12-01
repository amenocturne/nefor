local mock = require("libs.mock-provider")

local worker_source = [=[
import agents.{}
import nefor.{>>>, AgentError, TextAnswer, ToolApprovalPolicy, Toolset, compile_graph, source}

type Task {prompt: String}
let worker = agents.agent<Task, TextAnswer>("worker", agents.AgentConfig {
  system: "PROJECT_SKILLS_WORKER",
  workflow_start: agents.no_workflow_start,
  toolset: Toolset {policy: ToolApprovalPolicy.ReadOnly, tools: ["read_file"]},
})
compile_graph(source("task", Task {prompt: "Check project A"}) >>> worker)
]=]

local function respond(request)
  local worker = (request.system or ""):find("PROJECT_SKILLS_WORKER", 1, true)
  local reads, notices, applied = 0, {}, false
  for _, message in ipairs(request.messages) do
    if message.role == "tool" and message.name == "read_file" then reads = reads + 1 end
    if message.role == "tool" and message.name == "mag-apply" then applied = true end
    if message.role == "system" and type(message.content) == "string" then
      local root, name = message.content:match("^Project skills for (.-): ([%w-]+)%.")
      if root then notices[#notices + 1] = root:match("[^/]+$") .. ":" .. name end
    end
  end
  local raw = nefor.json.encode(request.messages)
  assert(not raw:find("Local instruction files available", 1, true))
  assert(raw:find("startup-probe", 1, true) and raw:find("global-probe", 1, true))

  if not worker and request.messages[#request.messages].content == "PROJECT_SKILLS_RESUME" then
    assert(table.concat(notices, ",") == "project-a:alpha-probe,project-b:beta-probe")
    return mock.text("resumed lead verified project skills")
  end

  if not worker then
    if reads == 0 then
      assert(#notices == 0)
      return mock.tool_call("read_file", {path = "initial.txt"})
    end
    reads = reads - 1
  end
  local expected = reads >= 1 and "project-a:alpha-probe" or ""
  if not worker and reads == 3 then expected = expected .. ",project-b:beta-probe" end
  local actual = table.concat(notices, ",")
  assert(actual == expected, (worker and "worker" or "lead") .. " reads=" .. reads
    .. " expected " .. expected .. " got " .. actual)

  if reads == 0 then return mock.tool_call("read_file", {path = "project-a/sub/first.txt"}) end
  if reads == 1 then return mock.tool_call("read_file", {path = "project-a/other/second.txt"}) end
  if worker then return mock.text("worker verified project skills") end
  if reads == 2 then return mock.tool_call("read_file", {path = "project-b/sub/first.txt"}) end
  if not applied then return mock.tool_call("mag-apply", {file = "worker.mag", content = worker_source}) end
  return mock.text("lead verified project skills")
end

mock.serve {respond = respond}
