-- The lead starts the workflow in workflow.mag, stops it if stop.txt is there, and answers with
-- what it hears of it. `AGENT` is what the agent's model does; each request it gets is kept in
-- requests.jsonl. With wait-for-turns.txt the lead only waits.
local mock = require("libs.mock-provider")

local function read(path)
  local file = io.open(path)
  if not file then return end
  local text = file:read("a")
  file:close()
  return text
end

local function keep(request)
  local file = assert(io.open("requests.jsonl", "a"))
  file:write(nefor.json.encode(request.messages), "\n")
  file:close()
end

local function lines(path)
  local _, count = (read(path) or ""):gsub("\n", "")
  return count
end

local function lead(messages)
  local turns = tonumber(read("wait-for-turns.txt") or "")
  if turns then
    -- Another graph runs beside the lead's (agents_host.lua). When the lead ends, nefor does.
    for _ = 1, 500 do
      if lines("outcomes.jsonl") >= turns then return mock.text("They have talked.") end
      mock.sleep(20)
    end
    return mock.error("they are still talking")
  end
  local last = messages[#messages]
  if last.name == "mag-apply" then
    local run = nefor.json.decode(last.content)
    if type(run) ~= "table" or run.status ~= "executing" then return mock.text(last.content) end
    if not read("stop.txt") then return mock.text("It runs.") end
    return mock.tool_call("mag-terminate", { run_id = run.run_id })
  end
  if last.content == "go" then
    return mock.tool_call("mag-apply", { file = "workflow.mag", content = read("workflow.mag") })
  end
  return mock.text(last.content)
end

return { respond = function(request)
  if not request.system:find("AGENT UNDER TEST", 1, true) then return lead(request.messages) end
  keep(request)
  return AGENT(request.messages, mock)
end }
