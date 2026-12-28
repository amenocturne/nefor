-- Fold live and saved MAG events alike. A task may take many model rounds.
-- Two firings of one actor may share a single busy interval.
local M = {}

local function command(actor)
  return actor.factory == "nefor.factory.shell-script" or actor.factory == "nefor.factory.process-exec"
end

local function count(actor, label)
  actor.counts = actor.counts or {}
  actor.counts[label] = (actor.counts[label] or 0) + 1
end

function M.firing(actors, body)
  local actor = actors[body.id]
  if actor and (actor.factory == "nefor.factory.task" or command(actor)) then count(actor, "firings") end
end

function M.arrival(actors, body)
  local actor = actors[body.from]
  if not actor or not body.value then return end
  local value = body.value.value
  if actor.factory == "nefor.factory.repeat" and body.wire == "nefor.repeat.Result" then
    if value.constructor == "Again" then count(actor, "retries") end
  elseif actor.factory == "nefor.factory.exit-code" and body.wire == "nefor.process.Outcome" then
    -- Only the workflow knows what the exit code means.
    count(actor, value.constructor)
  elseif command(actor) and body.wire == "nefor.process.Result" then
    local ended = value.termination
    if ended.constructor == "ProcessExited" then count(actor, "exit " .. ended.value.code)
    elseif ended.constructor == "ProcessSignaled" then count(actor, "signal " .. ended.value.signal)
    elseif ended.constructor == "ProcessTimedOut" then count(actor, "timeout " .. ended.value.milliseconds .. "ms") end
  end
end

return M
