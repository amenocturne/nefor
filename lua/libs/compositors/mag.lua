-- MAG run terminals across the owned executor's shutdown cutoff.
--
-- At cutoff the broker closes ordinary ingress and MAG's stdin. MAG then ends
-- every live run and writes each `mag.run_result`, but nothing reads those
-- lines into the log any more, so a run that was still live (the persistent
-- lead graph always is) stays started without a terminal.
--
-- `settle_runs_at_cutoff` delivers each `mag.execute` with a reply
-- registration for that run's `mag.run_result`. The broker captures the first
-- matching reply after cutoff, and this actor records it verbatim as MAG's
-- row. A terminal handled live (result or execute rejection) retires the
-- registration first. The broker matches only the declared fields.
local graph = require("nefor.graph_protocol")

local M = {}

function M.settle_runs_at_cutoff(spec)
  local name = spec.name
  local deliver_action = assert(nefor.engine.deliver_action, "run settlement requires the owned Lua executor")
  local retire_action = assert(nefor.engine.retire_action, "run settlement requires the owned Lua executor")
  local on_terminal = assert(nefor.engine.on_action_drain_terminal, "run settlement requires the owned Lua executor")
  local json = nefor.json
  -- run_id -> { scope = settlement id, execute = execute request id }
  local runs, by_scope = {}, {}

  local function forget(run_id)
    local run = runs[run_id]
    if not run then return end
    runs[run_id], by_scope[run.scope] = nil, nil
    pcall(retire_action, name, run.scope)
  end

  local deliver, publish = spec.to_plugin, spec.from_plugin
  spec.to_plugin = function(envs)
    for _, env in ipairs(envs) do
      local body = env.body
      local run_id = type(body) == "table" and body.kind == graph.execute.kind and body.run_id
      if env.replay or env.from == name or type(run_id) ~= "string" or runs[run_id] then
        deliver({ env })
      else
        local scope = { owner = name, id = "mag-run:" .. run_id, drain = true,
          matches = { { pointer = "/kind", value = graph.run_result.kind },
                      { pointer = "/run_id", value = run_id } } }
        deliver_action(name, scope, json.encode({ type = env.type, from = env.from, ts = env.ts, body = body }))
        runs[run_id], by_scope[scope.id] = { scope = scope.id, execute = body.id }, run_id
      end
    end
  end

  spec.from_plugin = function(envs)
    for _, env in ipairs(envs) do
      local body = env.body
      if type(body) == "table" then
        if body.kind == graph.run_result.kind then
          forget(body.run_id)
        elseif body.kind == graph.error.kind and body.in_reply_to ~= nil then
          for run_id, run in pairs(runs) do
            if run.execute == body.in_reply_to then forget(run_id) break end
          end
        end
      end
    end
    return publish(envs)
  end

  on_terminal(name, function(id, peer, line)
    local run_id = by_scope[id]
    if not run_id or peer ~= name then return end
    local ok, frame = pcall(json.decode, line)
    local body = ok and type(frame) == "table" and frame.body
    if type(body) ~= "table" or body.kind ~= graph.run_result.kind or body.run_id ~= run_id then return end
    runs[run_id], by_scope[id] = nil, nil
    -- No row: the captured MAG line is recorded unchanged.
    return function() end
  end)

  return spec
end

return M
