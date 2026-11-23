-- Each provider folds live gate facts for its own model actors. The notice is
-- request-local context, never a durable conversation message.
local M = {}

local function nonempty(value)
  return type(value) == "string" and value ~= ""
end

function M.new(provider, notice_for_root)
  local runs = {}
  local P = {}

  local function model_actor(invocation, conversation_id)
    if type(invocation) ~= "table" or not nonempty(invocation.run_id)
        or not nonempty(invocation.session_id) or not nonempty(invocation.model_actor_id)
        or not nonempty(invocation.conversation_id) or invocation.conversation_id ~= conversation_id then return nil end
    return invocation.model_actor_id
  end

  local function match_agent(invocation, conversation_id)
    local id = model_actor(invocation, conversation_id)
    local run = id and runs[invocation.run_id]
    local agent = run and run[id]
    if agent and agent.session_id == invocation.session_id
        and agent.conversation_id == conversation_id then return agent end
  end

  -- The first delivered completion establishes the live model actor. A late
  -- tool dispatch cannot recreate its entry after teardown.
  function P.request_delivered(request)
    local invocation = request.invocation
    local id = model_actor(invocation, request.conversation_id)
    if not id or id ~= invocation.actor_id then return end
    local run_id = invocation.run_id
    runs[run_id] = runs[run_id] or {}
    runs[run_id][id] = runs[run_id][id] or {
      session_id = invocation.session_id, conversation_id = request.conversation_id, projects = {},
    }
  end

  function P.observe(source, body, kind)
    if kind == "sessions.session_end" or kind == "sessions.session_start" then
      runs = {}
    elseif source == "mag" and kind == "mag.run_result" and body.run_id then
      runs[body.run_id] = nil
    elseif source == "mag" and kind == "mag.actor_killed" and body.id then
      local run = runs[body.run_id]
      if run then run[body.id] = nil end
    elseif source == "tool-gate" and kind == "tool.action_scope_entered" then
      local invocation = body.invocation
      local agent = type(invocation) == "table" and invocation.provider == provider
        and match_agent(invocation, invocation.conversation_id)
      if agent and nonempty(body.root) and agent.projects[body.root] == nil then
        local ok, notice = pcall(notice_for_root, body.root)
        if not ok then
          nefor.log.warn("provider: project skill discovery failed", { provider = provider, error = tostring(notice) })
        elseif notice then
          agent.projects[body.root] = notice
        end
      end
      return true
    end
  end

  function P.project(request, context)
    local agent = match_agent(request.invocation, request.conversation_id)
    if not agent then return context end
    local roots = {}
    for root, notice in pairs(agent.projects) do
      if notice then roots[#roots + 1] = root end
    end
    if #roots == 0 then return context end
    table.sort(roots)
    local function append(messages)
      local out = {}
      for index, message in ipairs(messages or {}) do out[index] = message end
      for _, root in ipairs(roots) do
        out[#out + 1] = { role = "system", content = agent.projects[root] }
      end
      return out
    end
    local projected = {}
    for field, value in pairs(context) do projected[field] = value end
    projected.messages = append(context.messages)
    if context.compaction then projected.tail_messages = append(context.tail_messages) end
    return projected, function()
      for _, root in ipairs(roots) do agent.projects[root] = false end
    end
  end

  return P
end

return M
