-- The gate decides whether a call may run. Here we add what an agent needs
-- before it uses a tool and before it reads the answer.
--
-- For example, suppose the lead's workflow consists of a command judged "unsure". In /safe,
-- tool-gate asks about mag-apply before the workflow starts. Follow the call id:
--
--   from_gate publishes chat.tool.permission_request
--   libs.tool-validator turns it into chat.tool.popup_request
--   frontend/chat/questions.lua answers with tool.permission_response
--   to_gate passes that answer back to the program
--
-- Whether the user says yes or no, the model gets a result. A refusal tells it why
-- the workflow didn't run. See docs/permissions.md for when the gate asks.
--
-- Learning about the folder waits for Git. Calls and permission decisions
-- must still reach the gate in the order the user made them.
local chat_protocol = require("nefor.chat_protocol")
local envelope = require("core.envelope")
local event = require("core.event")
local graph_protocol = require("nefor.graph_protocol")
local invocations = require("libs.invocation")
local tool_gate = require("tool-gate")
local output_dump = require("libs.tool.output-dump")
local permission_decided = require("nefor.approval_protocol").permission_decided
local replay = require("libs.sessions.replay")
local session_protocol = require("nefor.session_protocol")
local tool_display = require("nefor.tool_display")
local tool_protocol = require("nefor.tool_protocol")

local M = {}

-- The lead is one agent for the whole session. Any other is one only in its run.
local function principal_of(caller)
  if caller.principal == "lead" then return "lead:" .. caller.session_id end
  return table.concat({ "subagent", caller.session_id, caller.run_id, caller.actor_id }, ":")
end

-- `name` is the gate's name on the bus and `program` its executable. `opts`:
--
--   file_tool_source       the source of the file calls MAG runs after approval
--
--   cwd                    where a relative path starts
--   session_id             the session that is opened again, if one is
--   limits                 `result_bytes`: a longer result goes to a file, and the model gets
--                          the first `preview_bytes` of it. `instruction_files`: how many an
--                          agent is told of at once. `instruction_levels`: how many levels of
--                          folders below the agent's are searched for them outside Git
--   action_contexts        optional: `{ name, context }` for the actions that aren't tools, such as
--                          the steps of a workflow. `context.folders` says which folders they use
--   publish_action_scope   say on the bus which projects a conversation works in
--                          (`tool.action_scope_entered`), for example for their skills
function M.new(name, program, opts)
  local session_id = opts.session_id
  local bindings = require("libs.mag-run-bindings").new()
  local plugin

  local function publish(body) envelope.emit_as(name, nil, body) end

  -- === Instruction files ===

  -- The session remembers what the lead knows, so that it doesn't hear it twice.
  local function remember(principal, kind, path, scope)
    if not session_id or principal ~= "lead:" .. session_id then return end
    publish(tool_protocol.instruction_memory_recorded {
      session_id = session_id, observation = kind, path = path, scope = scope,
    })
  end

  local instructions = require("libs.instruction-files").new {
    most_files = opts.limits.instruction_files, levels = opts.limits.instruction_levels, on_learned = remember,
  }
  instructions.learn_tools(opts.action_contexts or {})

  local function report(err)
    if err then nefor.log.warn("Instruction scope query failed", { kind = err.kind, error = err.message }) end
  end

  -- Who made this call, if MAG started such a run. `body` is a tool call or an action.
  local function caller_of(body)
    local caller = invocations.validate(body.invocation)
    if caller and caller.actor_id == body.from and caller.capability_id == body.id and bindings.validate(caller) then
      return caller
    end
  end

  -- Tell the caller of this call about the folders that are new to it.
  local function remind(caller, tool_name, args, done)
    local principal = principal_of(caller)
    local function notice(text, root, scope)
      publish(chat_protocol.instruction_notice { notice_id = principal .. ":" .. scope .. ":" .. root,
        text = text, path = root, dir = root, invocation = caller })
    end
    instructions.remind(principal, { tool = tool_name, args = args }, opts.cwd, notice, done)
  end

  local function publish_projects(body, tool_name, done)
    if not opts.publish_action_scope or not body.invocation.conversation_id then return done() end
    local folders = instructions.folders_of_call(tool_name, body.args, opts.cwd)
    local published = {}
    local function look_at(index)
      if not folders[index] then return done() end
      instructions.resolve_scope(folders[index], function(scope, err)
        report(err)
        if err then return done() end
        if not published[scope.root] then
          published[scope.root] = true
          publish(tool_protocol.action_scope_entered { root = scope.root, invocation = body.invocation })
        end
        look_at(index + 1)
      end)
    end
    look_at(1)
  end

  -- What an agent has to know before `request`, an action, is carried out.
  local function announce_folders(request, go_on)
    local caller = caller_of(request)
    if not caller then return go_on() end
    remind(caller, request.operation, request.args, function(err)
      report(err)
      if err then return go_on() end
      publish_projects(request, request.operation, go_on)
    end)
  end

  -- === Out of the gate ===

  local function from_gate(body)
    if body.kind == tool_protocol.result.kind then
      output_dump.shorten(body, session_id, opts.limits)
    elseif tool_protocol.has_addressed_kind(body.kind, tool_protocol.invoke)
        and body.invocation and bindings.validate(body.invocation) then
      publish_projects(body, body.name, function() end)
    end
    publish(body)
  end

  -- === Into the gate ===

  local INVOKE = tool_protocol.addressed(name, tool_protocol.invoke).kind
  local ADVERTISE = tool_protocol.addressed(name, tool_protocol.advertise).kind

  local READ_BY_GATE = {
    [ADVERTISE] = true, [INVOKE] = true, [tool_protocol.addressed(name, tool_protocol.cancel).kind] = true,
    [tool_protocol.addressed(name, tool_protocol.kill).kind] = true,
    [tool_protocol.set_mode.kind] = true, [permission_decided.kind] = true,
    -- What the tools answer.
    [tool_protocol.prepared.kind] = true, [tool_protocol.stream.kind] = true, [tool_protocol.result.kind] = true,
    ["tool.file_source_lost"] = true,
  }

  local function forward(message)
    local sent, problem = plugin.tell(message.from, message.body)
    -- Nobody else would answer a call that the gate never read. Everyone hears of a gate that
    -- is gone when it exits.
    if not sent and message.body.kind == INVOKE then
      publish(tool_protocol.result { id = message.body.id, error = "Tool gate invocation refused: " .. problem.message })
    end
  end

  -- Returns the message of what is wrong with the displays of these tools.
  local function check_displays(body)
    for _, advertised in ipairs(body.tools) do
      local valid, problem = tool_display.validate(advertised.display)
      if not valid then
        return tool_protocol.advertise_error { source = body.source,
          message = "Invalid display for " .. advertised.name .. ": " .. problem }
      end
    end
  end

  local function read(message, done)
    local body = message.body
    if body.kind == graph_protocol.run_started.kind then
      bindings.bind(body, message.from)
      return done()
    end
    if body.kind == ADVERTISE then instructions.learn_tools(body.tools) end
    if body.kind == INVOKE then
      local caller = message.from == "mag" and caller_of(body)
      if caller then
        return remind(caller, body.name, body.args, function(err)
          report(err)
          forward(message)
          done()
        end)
      end
      nefor.log.warn("tool-gate: a call without a known caller; nobody hears of its instruction files", { tool = body.name })
    end
    forward(message)
    done()
  end

  -- The gate reads the messages in the order of the bus. When one waits for Git, those after
  -- it wait too.
  local waiting = {}
  local function read_next()
    if not waiting[1] then return end
    read(waiting[1], function()
      table.remove(waiting, 1)
      read_next()
    end)
  end

  local function to_gate(from, body)
    if body.kind == ADVERTISE then
      local problem = check_displays(body)
      if problem then return publish(problem) end
    end
    waiting[#waiting + 1] = { from = from, body = body }
    if #waiting == 1 then read_next() end
  end

  -- === The actor ===

  local function receive(entry)
    if entry.origin ~= "step" or (entry.target ~= nil and entry.target ~= name) then return end
    local message = event.decode(entry)
    if not message or message.decoded.type ~= "event" or message.decoded.from == name then return end
    if replay.bus_control(entry, message.decoded) == session_protocol.session_start.kind then
      session_id = message.body.session_id
    end
    if READ_BY_GATE[message.kind] or message.kind == graph_protocol.run_started.kind then
      to_gate(message.decoded.from, message.body)
    end
  end

  plugin = tool_gate.new {
    program = program, file_tool_source = opts.file_tool_source,
    on_ready = function() publish({ kind = name .. ".hello" }) end,
    on_message = from_gate,
    on_failed = function(id, problem)
      publish(tool_protocol.result { id = id, error = "Tool gate line could not be handled: " .. problem })
    end,
  }
  plugin.name = name
  plugin.receive_msg = receive

  function plugin.read_old(rows)
    for _, entry in ipairs(rows) do
      if replay.broadcast_step(entry) and event.kind(entry) == tool_protocol.instruction_memory_recorded.kind then
        local memory = event.decode(entry).body
        instructions.restore_memory("lead:" .. session_id, memory.observation, memory.path, memory.scope)
      end
    end
  end

  plugin.announce_folders = announce_folders
  plugin.resolve_scope = instructions.resolve_scope
  -- Tell the gate something that isn't for the bus. It waits behind the calls that wait for Git.
  plugin.deliver = to_gate
  return plugin
end

return M
