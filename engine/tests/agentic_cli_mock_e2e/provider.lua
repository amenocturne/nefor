-- Provider behavior for agentic_cli_mock_e2e.rs. The test selects this file
-- through NEFOR_MOCK_PROVIDER_SCRIPT; every prompt below is one the test sends.

local mock = require("libs.mock-provider")

local MAG_FILE = "octo-lighthouse.mag"
local OCTOPUS_SYSTEM = "Summarise octopuses in one sentence."
local LIGHTHOUSE_SYSTEM = "Summarise lighthouses in one sentence."
local COMBINE_SYSTEM = "Combine the two summaries above into one paragraph."
local DISPATCH_PROMPT = "summarise octopuses and lighthouses in parallel and combine into one paragraph"

-- A chain rather than a join keeps the run deterministic while still giving
-- the lead one dispatched run with three child agents. The last one authors
-- MAG source of its own, which lands in its workspace, not the lead's.
local MAG_PROGRAM = [=[
import core.types.{}
import nefor.actors.{}
import nefor.artifact.{}
import nefor.contracts.{}
import nefor.graph.{}

type InvestigationInput {prompt: String}
type OctopusSummary {content: String}
type LighthouseSummary {content: String}

let exact_model: fn(nefor.actors.ResolvedModel) -> nefor.actors.AuthoredModel = |model| => nefor.actors.AuthoredModel.ResolvedModel(model)
let resolved_model_value = nefor.actors.ResolvedModel {compaction_policy: nefor.actors.disabled_compaction, provider: "mock-plugin", model: "mock-model", reasoning_effort: nefor.actors.reasoning_effort("medium")}

let start = nefor.graph.source("task", InvestigationInput {prompt: "<initial task text>"})
let sx = nefor.actors.agent<nefor.actors.ResolvedModel, InvestigationInput, OctopusSummary>("sx", exact_model, nefor.actors.WorkerConfig<nefor.actors.ResolvedModel> {workflow_start: nefor.actors.WorkflowStart.Disabled, agent: nefor.actors.AgentConfig<nefor.actors.ResolvedModel> {model: resolved_model_value, system: "Summarise octopuses in one sentence.", toolset: nefor.contracts.Toolset {policy: nefor.contracts.ToolApprovalPolicy.ReadOnly, tools: ["mag-write-file", "mag-preview"]}}})
let sy = nefor.actors.agent<nefor.actors.ResolvedModel, core.types.Result<nefor.contracts.AgentError, OctopusSummary>, LighthouseSummary>("sy", exact_model, nefor.actors.WorkerConfig<nefor.actors.ResolvedModel> {workflow_start: nefor.actors.WorkflowStart.Disabled, agent: nefor.actors.AgentConfig<nefor.actors.ResolvedModel> {model: resolved_model_value, system: "Summarise lighthouses in one sentence.", toolset: nefor.contracts.Toolset {policy: nefor.contracts.ToolApprovalPolicy.Default, tools: []}}})
let combine = nefor.actors.agent<nefor.actors.ResolvedModel, core.types.Result<nefor.contracts.AgentError, LighthouseSummary>, nefor.contracts.TextAnswer>("combine", exact_model, nefor.actors.WorkerConfig<nefor.actors.ResolvedModel> {workflow_start: nefor.actors.WorkflowStart.Disabled, agent: nefor.actors.AgentConfig<nefor.actors.ResolvedModel> {model: resolved_model_value, system: "Combine the two summaries above into one paragraph.", toolset: nefor.contracts.Toolset {policy: nefor.contracts.ToolApprovalPolicy.ReadOnly, tools: ["mag-write-file", "mag-preview"]}}})
let result = nefor.graph.output<core.types.Result<nefor.contracts.AgentError, nefor.contracts.TextAnswer>>("result")
let topology: fn(nefor.graph.Graph) -> nefor.graph.Graph = |graph| => nefor.graph.add_edges(graph, [nefor.graph.edge(start, sx), nefor.graph.edge(sx, sy), nefor.graph.edge(sy, combine), nefor.graph.edge(combine, result)])
nefor.artifact.compile(topology)
]=]

local NOTES_FILE = "combine-notes.mag"
local NOTES_PROGRAM = [=[
import core.types.{}
import nefor.actors.{}
import nefor.artifact.{}
import nefor.contracts.{}
import nefor.graph.{}

type NoteInput {prompt: String}

let exact_model: fn(nefor.actors.ResolvedModel) -> nefor.actors.AuthoredModel = |model| => nefor.actors.AuthoredModel.ResolvedModel(model)
let resolved_model_value = nefor.actors.ResolvedModel {compaction_policy: nefor.actors.disabled_compaction, provider: "mock-plugin", model: "mock-model", reasoning_effort: nefor.actors.reasoning_effort("medium")}

let start = nefor.graph.source("note-task", NoteInput {prompt: "<note>"})
let note = nefor.actors.agent<nefor.actors.ResolvedModel, NoteInput, nefor.contracts.TextAnswer>("note-taker", exact_model, nefor.actors.WorkerConfig<nefor.actors.ResolvedModel> {workflow_start: nefor.actors.WorkflowStart.Disabled, agent: nefor.actors.AgentConfig<nefor.actors.ResolvedModel> {model: resolved_model_value, system: "Take a note.", toolset: nefor.contracts.Toolset {policy: nefor.contracts.ToolApprovalPolicy.Default, tools: []}}})
let result = nefor.graph.output<core.types.Result<nefor.contracts.AgentError, nefor.contracts.TextAnswer>>("result")
let topology: fn(nefor.graph.Graph) -> nefor.graph.Graph = |graph| => nefor.graph.add_edges(graph, [nefor.graph.edge(start, note), nefor.graph.edge(note, result)])
nefor.artifact.compile(topology)
]=]

local TEMPLATE_PROMPT = "check MAG authoring in a materialized worker"
local PLANNER_SYSTEM = "Plan one template authoring task."
local TEMPLATE_SYSTEM = "Author MAG in the materialized worker."
local TEMPLATE_TEXT = "The materialized worker previewed its own MAG source."
local TEMPLATE_PROGRAM = [=[
import nefor.{>>>, AgentConfig, WorkerConfig, WorkflowStart, AuthoredModel, DynamicList, ResolvedModel, TextAnswer, ToolApprovalPolicy, Toolset, agent, compile_graph, disabled_compaction, reasoning_effort, result_map, source, traverse}

let resolve: fn(ResolvedModel) -> AuthoredModel = |model| => AuthoredModel.ResolvedModel(model)
let fixture_model = ResolvedModel {compaction_policy: disabled_compaction, provider: "mock-plugin", model: "mock-model", reasoning_effort: reasoning_effort("medium")}
let plan = agent<ResolvedModel, String, DynamicList<String>>("plan", resolve, WorkerConfig<ResolvedModel> {workflow_start: WorkflowStart.Disabled, agent: AgentConfig<ResolvedModel> {model: fixture_model, system: "Plan one template authoring task.", toolset: Toolset {policy: ToolApprovalPolicy.Default, tools: []}}})
let worker = agent<ResolvedModel, String, TextAnswer>("template-worker", resolve, WorkerConfig<ResolvedModel> {workflow_start: WorkflowStart.Disabled, agent: AgentConfig<ResolvedModel> {model: fixture_model, system: "Author MAG in the materialized worker.", toolset: Toolset {policy: ToolApprovalPolicy.ReadOnly, tools: ["mag-write-file", "mag-preview"]}}})
compile_graph(result_map(source("task", "One occurrence") >>> plan, traverse("workers", worker)))
]=]

local OCTOPUS_TEXT = "Octopuses are highly intelligent cephalopods known for problem-solving and camouflage."
local LIGHTHOUSE_TEXT = "Lighthouses are coastal towers whose beams guide ships past hazards."
local COMBINED_TEXT = "Octopuses and the steadfast lighthouse are both vigilant sentinels, one beneath the waves and one above them."

local function contains(haystack, needle)
  return type(haystack) == "string" and string.find(haystack, needle, 1, true) ~= nil
end

local root = assert(os.getenv("NEFOR_DEV_DIR"))
local config_root = assert(os.getenv("NEFOR_TEST_PROMPT_CONFIG_ROOT"))
local function source(path)
  local file = assert(io.open(path, "r"))
  local content = file:read("*a")
  file:close()
  return content
end

local book = assert(os.getenv("NEFOR_TEST_MAG_DIR")) .. "/book/01. core"
local core_guide = source(book .. "/00. MAG in Five Minutes.md")
local nefor_guide = source(root .. "/mag/book/02. nefor/00. Nefor MAG in Five Minutes.md")
local embedded_modules = {
  { name = "agents", path = config_root .. "/mag/lib/agents.mag" },
  { name = "nefor.contracts", path = root .. "/mag/lib/nefor/contracts.mag" },
  { name = "nefor.shell", path = root .. "/mag/lib/nefor/shell.mag" },
}
local runtime_modules = { "", "workflow", "process", "path", "worktree",
  "collections", "retry", "actors" }

-- Inspect what the example agent really sends, not a second assembly in the test.
local function mag_prompt_problem(request, role, authored_system)
  local system = request.system
  if not system then return role .. " has no system prompt" end
  local markers = { authored_system, "# Reasoner mental model", core_guide, nefor_guide,
    "# MAG references", "Full MAG Book: `" .. book .. "/README.md`", "## Public modules" }
  for _, module in ipairs(embedded_modules) do
    markers[#markers + 1] = "- `" .. module.name .. "` — `" .. module.path .. "` (source below)"
  end
  for _, module in ipairs(runtime_modules) do
    local name = module == "" and "nefor" or "nefor." .. module
    local path = module == "" and "nefor.mag" or "nefor/" .. module .. ".mag"
    markers[#markers + 1] = "- `" .. name .. "` — `" .. root .. "/mag/lib/" .. path .. "` (read when needed)"
  end
  for _, module in ipairs(embedded_modules) do
    markers[#markers + 1] = "### Module `" .. module.name .. "`"
    markers[#markers + 1] = source(module.path)
  end
  for _, marker in ipairs({ "## Toolsets",
    "`nefor.read_only_tools` — policy `ToolApprovalPolicy.ReadOnly`:", "- `mag-preview`",
    "`nefor.general_tools` — policy `ToolApprovalPolicy.Default`:", "- `write_file`", "# MAG workspace" }) do
    markers[#markers + 1] = marker
  end
  local previous = 1
  for _, marker in ipairs(markers) do
    local first, last = system:find(marker, previous, true)
    if not first then return role .. " prompt missing or misordered: " .. marker:sub(1, 150) end
    previous = last + 1
  end
  local _, embedded = system:gsub("### Module `", "")
  if embedded ~= #embedded_modules or contains(system, "- `agents.models`")
      or contains(system, "- `nefor.graph`") or contains(system, "- `nefor.human`") then
    return role .. " prompt should embed agents, contracts and shell and not list internal modules"
  end
end

-- An agent without MAG tools is not taught MAG: no section of the MAG context.
local function ordinary_prompt_problem(request, role, authored_system)
  local system = request.system
  if not contains(system, authored_system) then return role .. " prompt lacks its authored system" end
  for _, marker in ipairs({ "# Reasoner mental model", "# MAG in Five Minutes", "# MAG references",
    "## Public modules", "## Toolsets", "# MAG workspace" }) do
    if contains(system, marker) then return role .. " has no MAG tools but its prompt has " .. marker end
  end
end

local function text_of(content)
  if type(content) == "string" then return content end
  return nefor.json.encode(content)
end

-- The typed agents' result types are declared in MAG_PROGRAM above.
local function typed_result(last, value)
  if last.role == "tool" and last.name == "write_output" then
    return mock.tool_call("submit_output", {})
  end
  if last.role == "tool" and last.name == "submit_output" then
    return mock.error("typed result was rejected: " .. text_of(last.content))
  end
  return mock.tool_call("write_output", { new_string = nefor.json.encode(value), validate = true })
end

local function writable_path(system, template)
  local prefix = template and "your own folder under " or ""
  local tail = template and ", at your node's path in the workflow tree%." or "\n"
  return system:match("# MAG workspace\n\nWritable source directory: " .. prefix .. "`([^`]+)`" .. tail)
end

local function author(request, last, authored_system, template)
  local role = template and "materialized worker" or "structured worker"
  local problem = mag_prompt_problem(request, role, authored_system)
  if problem then return mock.error(problem) end
  local workspace = writable_path(request.system, template)
  local suffix = template and "/mag/runs/[^/]+$" or "/mag/runs/[^/]+/sx$"
  if not workspace or not workspace:match(suffix) then
    return mock.error(role .. " had unexpected workspace text: " .. tostring(workspace))
  end
  if last.role ~= "tool" then
    return mock.tool_call("mag-write-file", { file = NOTES_FILE, new_string = NOTES_PROGRAM })
  end
  if last.name == "mag-write-file" then
    local receipt = nefor.json.decode(text_of(last.content))
    local path = receipt.source_path
    local matches = false
    if type(path) == "string" then
      if template then
        matches = path:sub(1, #workspace + 1) == workspace .. "/"
          and path:sub(#workspace + 2):match("^workers/[^/]+/template%-worker/combine%-notes%.mag$")
      else
        matches = path == workspace .. "/" .. NOTES_FILE
      end
    end
    if not matches then return mock.error(role .. " workspace disagreed with write receipt: " .. tostring(path)) end
    return mock.tool_call("mag-preview", { file = NOTES_FILE })
  end
  if last.name == "mag-preview" then
    local receipt = nefor.json.decode(text_of(last.content))
    if not contains(receipt.workflow_tree, "- note-taker") then
      return mock.error(role .. " did not preview its own source: " .. text_of(last.content))
    end
  elseif template or (last.name ~= "write_output" and last.name ~= "submit_output") then
    return mock.error(role .. " received unexpected tool result: " .. tostring(last.name))
  end
  if template then return mock.text(TEMPLATE_TEXT) end
  return typed_result(last, { content = OCTOPUS_TEXT })
end

-- The combining node writes a program into its own workspace, compiles it
-- there, and then asks for the lead's file by name. That name does not exist
-- in its workspace, so it answers only once the lead's file proved unreachable.
local function combine(request, last)
  local workspace = writable_path(request.system, false)
  if not workspace or not workspace:match("/mag/runs/[^/]+/combine$") then
    return mock.error("bad static text worker workspace: " .. tostring(workspace))
  end
  if last.role ~= "tool" then
    return mock.tool_call("mag-write-file", { file = NOTES_FILE, new_string = NOTES_PROGRAM })
  end
  local content = text_of(last.content)
  if last.name == "mag-write-file" then
    if nefor.json.decode(content).source_path ~= workspace .. "/" .. NOTES_FILE then
      return mock.error("combine wrote outside its own workspace: " .. content)
    end
    return mock.tool_call("mag-preview", { file = NOTES_FILE })
  end
  if last.name == "mag-preview" then
    if contains(content, "workflow_tree") and contains(content, "- note-taker") then
      return mock.tool_call("mag-preview", { file = MAG_FILE })
    end
    if contains(content, "source unavailable: " .. MAG_FILE) then return mock.text(COMBINED_TEXT) end
  end
  return mock.error("unexpected tool result for combine from " .. tostring(last.name) .. ": " .. content)
end

local function lead_after_tool(tool)
  if tool.name == "read_file" then return mock.text("README: " .. text_of(tool.content)) end
  if tool.name == "mag-write-file" then
    local file = contains(text_of(tool.content), "/template-authoring.mag") and "template-authoring.mag" or MAG_FILE
    return mock.tool_call("mag-apply", { file = file })
  end
  if tool.name == "mag-apply" then
    -- A fast run completes inside the apply result; otherwise the result
    -- arrives later as a user message.
    if contains(text_of(tool.content), COMBINED_TEXT) then return mock.text(COMBINED_TEXT) end
    return mock.text("Started the MAG run.")
  end
  return mock.error("unexpected tool result from " .. tostring(tool.name))
end

local function respond(request)
  local last = request.messages[#request.messages]
  if contains(request.system, OCTOPUS_SYSTEM) then return author(request, last, OCTOPUS_SYSTEM, false) end
  for _, ordinary in ipairs({
    { LIGHTHOUSE_SYSTEM, "lighthouse worker", { content = LIGHTHOUSE_TEXT } },
    { PLANNER_SYSTEM, "planner", { "write and preview a note" } },
  }) do
    if contains(request.system, ordinary[1]) then
      local problem = ordinary_prompt_problem(request, ordinary[2], ordinary[1])
      if problem then return mock.error(problem) end
      return typed_result(last, ordinary[3])
    end
  end
  if contains(request.system, TEMPLATE_SYSTEM) then return author(request, last, TEMPLATE_SYSTEM, true) end
  if contains(request.system, COMBINE_SYSTEM) then
    local problem = mag_prompt_problem(request, "static text worker", COMBINE_SYSTEM)
    if problem then return mock.error(problem) end
    return combine(request, last)
  end

  if last.role == "tool" then return lead_after_tool(last) end
  local prompt = text_of(last.content)
  if contains(prompt, COMBINED_TEXT) then return mock.text(COMBINED_TEXT) end
  if contains(prompt, "[mag_run(run_name=template-authoring,") then return mock.text("Template run settled.") end
  if prompt == TEMPLATE_PROMPT then
    return mock.tool_call("mag-write-file", { file = "template-authoring.mag", new_string = TEMPLATE_PROGRAM })
  end
  if prompt == "Summarise octopuses in one sentence." then
    local problem = mag_prompt_problem(request, "lead", "# Lead")
    if problem then return mock.error(problem) end
    local workspace = writable_path(request.system, false)
    if not workspace or not workspace:match("/mag/lead$") then return mock.error("bad lead workspace") end
    return mock.text(OCTOPUS_TEXT)
  end
  if prompt == "read readme" then return mock.tool_call("read_file", { path = "README.md" }) end
  if prompt == "hello" then return mock.text("hello") end
  if prompt == "--help" then return mock.text("received the literal --help prompt") end
  if prompt == "fail" then return mock.error("scripted provider failure") end
  if contains(prompt, DISPATCH_PROMPT) then
    return mock.tool_call("mag-write-file", { file = MAG_FILE, new_string = MAG_PROGRAM })
  end
  if contains(prompt, "SLOW_STREAM_REGRESSION_") then
    -- Give the provider a descendant so the test can check that the runtime reaps it too.
    os.execute("sleep 1.2")
    return mock.text("slow regression payload acknowledged")
  end
  return mock.error("agentic_cli_mock_e2e has no scripted answer for: " .. prompt)
end

-- Startup-readiness cases delay or withhold the provider hello.
local hello
if os.getenv("NEFOR_TEST_PROVIDER_HELLO") == "withhold" then hello = false end
if os.getenv("NEFOR_TEST_PROVIDER_HELLO") == "delay" then hello = { delay_ms = 500 } end
mock.serve { respond = respond, hello = hello }
