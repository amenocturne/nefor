-- Tools under one name on the bus. lua/libs/tool/init.lua explains the messages.

local approval = require("nefor.tool_approval")
local definitions = require("libs.tool.definition")
local envelope = require("core.envelope")
local event = require("core.event")
local tool_protocol = require("nefor.tool_protocol")

local M = {}

-- `fields` without those that say which call it is.
local function result_fields(fields)
  local copy = {}
  for key, value in pairs(fields or {}) do copy[key] = value end
  copy.kind, copy.id = nil, nil
  return copy
end

-- The tool gate says the same when no source has the tool.
local function unknown_tool(name, available)
  local offer = "no tools are available"
  if #available > 0 then offer = "available tools: " .. table.concat(available, ", ") end
  return "unknown tool `" .. tostring(name) .. "`; " .. offer
end

-- `opts`: `name`, `tools`, and optionally `emit(body)`, which sends its messages.
function M.new(opts)
  local name = opts.name
  local names, by_name = {}, {}
  for i, definition in ipairs(opts.tools) do
    local place = ("tool.source `%s`: tool `%s` "):format(name, definition.name)
    if by_name[definition.name] then error(place .. "is defined twice", 2) end
    if type(definition.description) ~= "string" then
      error(place .. "is offered to all agents and needs a description that doesn't depend on a request", 2)
    end
    names[i], by_name[definition.name] = definition.name, definition
  end

  local source = { name = name, tools = opts.tools }
  local open = {} -- the calls without a result, by ID

  -- What a tool says may be too long for a message, or not be text. Its caller still
  -- needs an answer.
  local function publish(body)
    local sent, problem = envelope.checked_emit_as(name, nil, body)
    if sent then return end
    nefor.log.error("tool.source: a message could not be sent",
      { source = name, id = body.id, kind = body.kind, error = tostring(problem) })
    if body.id and body.error_code ~= "output_rejected" then
      source.result(body.id, { error = name .. ": response could not be published", error_code = "output_rejected" })
    end
  end
  local emit = opts.emit or publish

  function source.get(tool_name) return by_name[tool_name] end

  function source.advertise(gate)
    local specs = {}
    for i, definition in ipairs(opts.tools) do specs[i] = definition.spec() end
    emit(tool_protocol.addressed(gate, tool_protocol.advertise) {
      source = name, tools = nefor.json.mark_array(specs),
    })
  end

  -- Ends a call: `fields` have its `output` or `error`, and what else belongs to the result.
  function source.result(id, fields)
    open[id] = nil
    local result = result_fields(fields)
    result.id = id
    emit(tool_protocol.result(result))
  end

  -- `phase` is `prepare` until the caller has an answer, then `prepared`, and `execute`
  -- once the tool runs.
  local function open_call(definition, body, args, phase)
    local id = body.id
    local call = { id = id, name = definition.name, args = args, request = body, policy = body.approval_policy,
      phase = phase }
    open[id] = call

    function call.settled() return open[id] ~= call end

    function call.err(message, fields)
      if call.settled() then return end
      local result = result_fields(fields)
      result.error, result.output = tostring(message), nil
      source.result(id, result)
    end

    function call.ok(output, fields)
      if call.settled() then return end
      if call.phase ~= "execute" then return call.err(call.name .. ": a call can only succeed from execute") end
      local result = result_fields(fields)
      result.output, result.error = output, nil
      source.result(id, result)
    end

    function call.stream(stream, text, fields)
      local message = result_fields(fields)
      message.id, message.stream, message.text = id, stream, text
      emit(tool_protocol.stream(message))
    end

    function call.decided(result, reason)
      if call.settled() or call.phase ~= "prepare" then return end
      local problem = approval.check_decision(result, reason)
      if problem then
        problem = result == nil and reason or ("its %s decision is invalid: %s"):format(call.policy, problem)
        return call.err(call.name .. ": this call could not be decided: " .. problem)
      end
      call.phase = "prepared"
      emit(tool_protocol.prepared { id = id, decision = result, reason = reason })
    end

    return call
  end

  -- When a function of a tool raises, its call ends with that error.
  local function run(call, what, work)
    local ran, problem = pcall(work, call.args, call)
    if ran then return end
    nefor.log.error("tool.source: a tool raised",
      { source = name, tool = call.name, id = call.id, error = tostring(problem) })
    call.err(call.name .. ": `" .. what .. "` failed: " .. tostring(problem))
  end

  -- An agent has only the tools of its `allowlist`, and to it the others don't exist.
  local function offered(allowlist)
    if not allowlist then return names, by_name end
    local offered_names, tools = {}, {}
    for _, tool_name in ipairs(allowlist) do
      if by_name[tool_name] and not tools[tool_name] then
        tools[tool_name] = by_name[tool_name]
        offered_names[#offered_names + 1] = tool_name
      end
    end
    return offered_names, tools
  end

  -- The tool that a message calls and its arguments, or nil once the call has ended with
  -- what is wrong with it.
  local function called(body)
    local available, tools = offered(body.allowlist)
    local definition, args = tools[body.name], body.args
    if not definition then return source.result(body.id, { error = unknown_tool(body.name, available) }) end
    if args == nil then args = {} end
    local problem = definition.check(args)
    if problem then return source.result(body.id, { error = problem }) end
    return definition, args
  end

  function source.prepare(body)
    local definition, args = called(body)
    if not definition then return end
    local call = open_call(definition, body, args, "prepare")
    if definition.prepare ~= definitions.nothing then
      run(call, "prepare", definition.prepare)
      if call.settled() then return end
    end
    local result, reason = definition.decide(call.policy, args, call)
    if result ~= definitions.deferred then call.decided(result, reason) end
  end

  function source.invoke(body)
    local definition, args = called(body)
    if not definition then return end
    local call = open[body.id]
    if call and call.name == definition.name and call.phase == "prepared" then
      -- Whoever allowed it may have changed its arguments.
      call.args, call.request, call.phase = args, body, "execute"
    else
      call = open_call(definition, body, args, "execute")
    end
    run(call, "execute", definition.execute)
  end

  -- Returns the call, or nil when it had ended.
  function source.cancel(body)
    local call = open[body.id]
    if not call then return nil end
    open[body.id] = nil
    local cancel = by_name[call.name].cancel
    if cancel and call.phase == "execute" then cancel(call) end
    return call
  end

  local handlers = {
    [tool_protocol.addressed(name, tool_protocol.prepare).kind] = source.prepare,
    [tool_protocol.addressed(name, tool_protocol.invoke).kind] = source.invoke,
    [tool_protocol.addressed(name, tool_protocol.cancel).kind] = source.cancel,
  }
  function source.receive(body)
    local handle = handlers[body.kind]
    if handle then handle(body) end
  end

  return source
end

-- An actor for tools that only need Lua. `opts`: the `source`, and the name of the `gate`
-- that it offers them to whenever that starts.
function M.actor(opts)
  local source, gate = opts.source, opts.gate
  local function receive_msg(entry)
    if entry.target then return end
    local message = event.decode(entry)
    if not message then return end
    if message.kind == gate .. ".hello" then return source.advertise(gate) end
    source.receive(message.body)
  end
  return { name = source.name, source = source, receive_msg = receive_msg }
end

return M
