-- The lead starts the workflow in workflow.mag, stops it if stop.txt is there, and answers with
-- what it hears of it. Before it stops it, it waits for the files that stop.txt names. `AGENT` is what the agent's model does; each request it gets is kept in
-- requests.jsonl. With wait-for-turns.txt the lead only waits.
--
-- With a `COMPACT` the model has a window of 100 tokens, and this makes the checkpoints of
-- conversations. What it gets is kept in compactions.jsonl. A checkpoint is one more message
-- here, the first that the model reads.
local mock = require("libs.mock-provider")

local function read(path)
  local file = io.open(path)
  if not file then return end
  local text = file:read("a")
  file:close()
  return text
end

-- Keeps what the model reads, and returns it.
local function keep(name, request)
  local messages = request.messages
  if request.shortened then
    messages = { { role = "checkpoint", content = request.shortened.checkpoint.artifact } }
    table.move(request.shortened.messages, 1, #request.shortened.messages, 2, messages)
  end
  local file = assert(io.open(name, "a"))
  file:write(nefor.json.encode(messages), "\n")
  file:close()
  return messages
end

local function lines(path)
  local _, count = (read(path) or ""):gsub("\n", "")
  return count
end

local function wait_until(is_so)
  for _ = 1, 500 do
    if is_so() then return true end
    mock.sleep(20)
  end
end

local function lead(messages)
  local turns = tonumber(read("wait-for-turns.txt") or "")
  if turns then
    -- Another graph runs beside the lead's (agents_host.lua). When the lead ends, nefor does.
    local talked = wait_until(function() return lines("outcomes.jsonl") >= turns end)
    return talked and mock.text("They have talked.") or mock.error("they are still talking")
  end
  local last = messages[#messages]
  if last.name == "mag-apply" then
    local run = nefor.json.decode(last.content)
    if type(run) ~= "table" or run.status ~= "executing" then return mock.text(last.content) end
    local stop = read("stop.txt")
    if not stop then return mock.text("It runs.") end
    for name in stop:gmatch("%S+") do wait_until(function() return lines(name) > 0 end) end
    return mock.tool_call("mag-terminate", { run_id = run.run_id })
  end
  if last.content == "go" then
    return mock.tool_call("mag-apply", { file = "workflow.mag", content = read("workflow.mag") })
  end
  return mock.text(last.content)
end

return { respond = function(request)
  if not request.system:find("AGENT UNDER TEST", 1, true) then return lead(request.messages) end
  return AGENT(keep("requests.jsonl", request), mock)
end, compact = COMPACT and function(request)
  return COMPACT(keep("compactions.jsonl", request), mock)
end, context_windows = COMPACT and { ["mock-model"] = 100 } }
