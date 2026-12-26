-- The `tools` node: the calls of one answer go in, and one result for each comes out, in the
-- order of the calls.
--
--   Calls ──> the tool gate ─┬─> Results
--                            └─> Notice   what the agent should know of a project that it
--                                         begins to work in
--
-- The gate decides about each call, asks the user if it has to, and has it done. A call
-- that isn't allowed has a result too: the reason, for the model to read.
local conversation = require("nefor.conversation_protocol")
local image = require("nefor.image_media")
local tool = require("nefor.tool_protocol")
local uuid = require("core.envelope").uuid_lite

local UNREADABLE = "The arguments aren't a JSON object, so the call was not made. Pass {} for a tool without arguments."

local STOPPED = "The turn was stopped before this call was made."

-- MAG starts these itself, once the gate has allowed them.
local FILE_TOOLS = { read_file = true, read_image = true, write_file = true }

local function starts_workflows(config, call)
  local starter = config.workflow_start_tool
  return starter.constructor == "Some" and starter.value == call.name
end

-- A call as the gate takes it, with who asks for it.
local function request(node, call, asked)
  local config, run = node.config, node.context
  local id, policy = run.scope .. "/tool:" .. uuid(), config.tool_approval_policy.constructor
  return tool.invoke {
    id = id, from = node.node_id, name = call.name,
    args = { args = call.arguments, allowlist = config.tools, approval_policy = policy,
      file_continuation = FILE_TOOLS[call.name] },
    invocation = {
      session_id = run.session_id, run_id = node.run_id, run_scope = run.scope, actor_id = node.node_id,
      capability_id = id, principal = run.principal, creator_policy = policy,
      conversation_id = asked.conversation_id, provider = asked.provider, model = asked.model,
      tool_call_id = call.id,
      -- Where the result of a workflow goes that isn't quick.
      deferred_input = starts_workflows(config, call) and config.workflow_results or nil,
    },
  }
end

local function is_object(value) return type(value) == "table" and not nefor.json.is_array(value) end

-- What came of a call. Of a long text the two ends are enough, since a model never reads more
-- of it at once (nudges.lua).
local function result_of(node, call, reply)
  local output = reply.output
  local failed = reply.unanswered or tool.has_error(reply)
  if reply.unanswered then
    output = tool.CUT_OFF
  elseif failed then
    output = "[tool error] " .. reply.error
  end
  if output == nil then output = "" end
  local path = reply.output_path
  local result = { call_id = call.id, name = call.name, content = output, size = 0,
    output_path = { present = path ~= nil, value = path or "" },
    failed = failed, started_workflow = reply.completion_delivery == "async", unreadable = reply.unreadable == true }
  if not image.is_image(output) then
    local text, size = node.services.model_context.prepare_text(output)
    result.content, result.size = text, size or #text
  end
  return result
end

local function results_of(node)
  local results = nefor.json.mark_array({})
  for i, call in ipairs(node.state.calls) do results[i] = result_of(node, call, node.state.replies[i]) end
  return results
end

local function finished(node)
  local notices = node.state.notices
  node.state.notices = {}
  return { Notice = #notices > 0 and table.concat(notices, "\n\n") or nil, Results = results_of(node) }
end

local function about_each_running(node, message)
  local messages = {}
  for id in pairs(node.state.places) do messages[#messages + 1] = message { id = id } end
  return messages
end

-- A lead that the user stopped can't wait for the tools to answer. Its history
-- still needs one result per call, even when the tool never replies.
local function stop_lead(node)
  local state, messages = node.state, {}
  for id, place in pairs(state.places) do
    if starts_workflows(node.config, state.calls[place]) then
      -- Refuse the launch if still pending. Otherwise let the workflow run
      -- and take its receipt now, so the agent knows to expect its result.
      messages[#messages + 1] = tool.cancel { id = id, request_receipt = true }
    else
      messages[#messages + 1] = tool.kill { id = id }
      state.places[id] = nil
      state.replies[place] = { unanswered = true }
    end
  end
  if next(state.places) then return { ask = messages } end
  local done = finished(node)
  done.say = messages
  return done
end

return require("nodes.ports") {
  name = "tools",
  -- A notice comes first, so that it goes to the model together with the results.
  outputs = { "Notice", "Results" },

  -- What each conversation was told of. After a rewind it can be missing there.
  remembers = {
    [tool.action_scope_entered.kind] = function(memory, entered)
      local id = entered.invocation.conversation_id
      memory[id] = memory[id] or {}
      memory[id][entered.root] = true
    end,
    [conversation.rewound.kind] = function(memory, rewound) memory[rewound.conversation_id] = nil end,
  },

  open = function(node, memory)
    node.state = {
      told_before = memory,
      turn = nil,    -- the turn of the answer that is worked on, …
      calls = nil,   -- … its calls, …
      replies = nil, -- … what came of them, …
      places = {},   -- … and the places of those that still run, by the id of the request
      notices = {},  -- about projects, for the model
      -- `projects` are those that the model was told of, and `conversation_id` is its
      -- conversation. Both are known with the first calls.
    }
  end,

  input = {
    Calls = function(node, asked)
      node.state.turn, node.state.calls, node.state.replies = asked.turn, asked.calls, {}
      node.state.conversation_id = asked.conversation_id
      node.state.projects = node.state.projects or node.state.told_before[asked.conversation_id] or {}
      local requests = {}
      for i, call in ipairs(asked.calls) do
        if node.is_stopped(asked.turn) then
          node.state.replies[i] = { error = STOPPED }
        elseif is_object(call.arguments) then
          local wanted = request(node, call, asked)
          node.state.places[wanted.id] = i
          requests[#requests + 1] = wanted
        else
          node.state.replies[i] = { unreadable = true, error = UNREADABLE }
        end
      end
      if #requests == 0 then return finished(node) end
      return { ask = requests }
    end,
  },

  hears = {
    [conversation.turn_stopped.kind] = function(node, stop)
      if node.state.turn ~= stop.turn or not next(node.state.places) then return end
      if node.context.principal == "lead" then return stop_lead(node) end
      return { ask = about_each_running(node, tool.cancel) }
    end,

    [tool.result.kind] = function(node, reply)
      local place = node.state.places[reply.id]
      if not place then return end
      node.state.places[reply.id] = nil
      node.state.replies[place] = reply
      if not next(node.state.places) then return finished(node) end
    end,

    -- The gate says in which project a call works, before the call has its result.
    [tool.action_scope_entered.kind] = function(node, entered)
      if not node.state.places[entered.invocation.capability_id] or node.state.projects[entered.root] then return end
      node.state.projects[entered.root] = true
      table.insert(node.state.notices, node.services.project_notice(entered.root))
    end,

    [conversation.rewound.kind] = function(node, rewound)
      if rewound.conversation_id == node.state.conversation_id then node.state.projects = {} end
    end,
  },

  close = function(node) return about_each_running(node, tool.kill) end,
}
