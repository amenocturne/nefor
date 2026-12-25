-- The actors of the programs that do things: `basic-tools` for files, pictures and commands,
-- and `git-worktree`. Both work for the actions actor (lua/libs/actions/actor.lua).
local action = require("nefor.action_protocol")
local tool_protocol = require("nefor.tool_protocol")
local envelope = require("core.envelope")
local event = require("core.event")
local json_lines_plugin = require("libs.json-lines-plugin")
local output_dump = require("libs.tool.output-dump")
local tool = require("libs.tool")

local M = {}

-- An actor around a program that does actions. It passes them on as `{ id, operation, args }`
-- and brings back what the program answers. `opts`:
--
--   name, command, actions
--   on_ready()                       the program takes work, and that is said on the bus
--   on_line(line)                    optional: true if the line is not about an action
--   receive_msg(entry)               optional
local function program_of_actions(opts)
  local name = opts.name
  local plugin, reports
  plugin = json_lines_plugin.new {
    name = name, command = opts.command,
    on_ready = function()
      if not reports.ready() then return end
      if opts.on_ready then opts.on_ready() end
      envelope.emit_as(name, nil, { kind = name .. ".hello" })
    end,
    on_line = function(line)
      if opts.on_line and opts.on_line(line) then return end
      if line.stream ~= nil then return reports.stream(line.id, line) end
      reports.result(line.id, line)
    end,
    on_failed = function(id, message)
      reports.result(id, { error = "Capability result could not be handled: " .. message })
    end,
    receive_msg = opts.receive_msg,
  }
  reports = opts.actions.attach_peer(name, {
    invoke = function(id, operation, args) return plugin.send { id = id, operation = operation, args = args } end,
    cancel = function(id) return plugin.send { id = id, operation = "capability.cancel" } end,
  })
  return plugin
end

-- `options`: `binary` and `actions`.
function M.git_worktree_actor_spec(options)
  return program_of_actions { name = "git-worktree", command = { options.binary }, actions = options.actions }
end

local function basic_tools_command(binary, limits, prepared_writes_only)
  local command = {
    binary,
    "--read-file-max-bytes", tostring(limits.result_bytes),
    "--edit-file-max-bytes", tostring(limits.edited_file_bytes),
    "--image-file-max-bytes", tostring(limits.image_file_bytes),
    "--sent-image-max-bytes", tostring(limits.sent_image_bytes),
    "--command-output-max-bytes", tostring(limits.command_output_bytes),
  }
  if prepared_writes_only then command[#command + 1] = "--prepared-writes-only" end
  return command
end

-- The tools of lua/libs/basic-tools, and the program behind them. A call comes from one of
-- two sides, and either way it becomes an action:
--
--   the gate   basic-tools.tool.prepare, .invoke, .cancel
--   MAG        basic-tools.file.execute   a file call of a workflow that the gate has allowed.
--                                         MAG starts these itself, in its own order
--              basic-tools.file.detach    nobody waits for its result any more
--              basic-tools.file.abandon   it won't be executed
--
-- `options`:
--
--   binary, actions, gate   the program, the actions actor and the name of the gate
--   limits                  how much is too much, in bytes: `result_bytes` of what one call
--                           can read, `preview_bytes` of a result that is too long,
--                           `edited_file_bytes`, `image_file_bytes`, `sent_image_bytes` and
--                           `command_output_bytes` (plugins/basic-tools/README.md)
--   decide_write            what a write means, see lua/libs/basic-tools
--   prepared_writes         instead of it: decide about the file that a path leads to, see
--                           lua/libs/basic-tools/write-continuation.lua
--   before_dispatch(request, go_on)   optional: what comes before a file call of MAG
--   file_replies            optional: where MAG finds what was read (lua/libs/private-bodies.lua),
--                           instead of on the bus
function M.basic_actor_spec(options)
  local name, gate = "basic-tools", options.gate
  local plugin, source, writes

  -- === A call of a tool becomes an action ===

  -- Under two names, because what a file call of MAG reads doesn't come back over the bus.
  local caller = envelope.next_id(name .. "-tool-source")
  local private_caller = envelope.next_id(name .. "-private-read-source")
  local private_answers = options.actions.private_answers(private_caller)

  local calls = {}      -- the calls that wait for an action, by the action's id
  local action_ids = {} -- … and those ids, by the call's
  local file_calls = {} -- the calls of MAG that have no result yet: { name, subscribed, session_id }
  local mag_lost = false

  local function forget(call)
    local id = action_ids[call.id]
    if not id then return end
    action_ids[call.id], calls[id] = nil, nil
    private_answers.forget(id)
    return id
  end

  local function invoke(call, operation, args)
    if writes and operation == "write_file" then return writes.execute(call, args) end
    local id = envelope.next_id("routed-action")
    action_ids[call.id], calls[id] = id, call
    local file_call, from = file_calls[call.id], caller
    if file_call and operation == "read_file" then
      from = private_caller
      if file_call.subscribed then private_answers.expect(id) end
    end
    envelope.emit_as(from, nil, action.request {
      id = id, executor = options.actions.name, operation = operation, args = args,
      image_reference = operation == "read_image" or nil,
    })
  end

  local function cancel(call)
    local id = forget(call)
    -- A file call of MAG was allowed and goes on; only nobody waits for it.
    if not id or file_calls[call.id] then return end
    envelope.emit_as(caller, nil, action.cancel { id = id, executor = options.actions.name })
  end

  local function from_actions(body)
    if body.kind == action.pending_result_kind then
      body = private_answers.take(body)
    elseif body.caller ~= caller then
      return
    end
    local call = body and calls[body.id]
    if not call then return end
    if body.kind == action.stream.kind then
      return call.stream(body.stream, body.text, { skipped_bytes = body.skipped_bytes })
    end
    forget(call)
    if body.error ~= nil then return call.err(body.error, { error_code = body.error_code }) end
    if body.image_occurrence then
      -- The session has the bytes of an image once, in this answer. Whatever is said of the
      -- image from here on has only its name.
      return call.ok { type = "media", media_type = body.output.media_type, filename = body.output.filename,
        occurrence = body.image_occurrence }
    end
    call.ok(body.output)
  end

  -- === The tools ===

  local function publish_file_result(call, body)
    if not call.subscribed then return end
    body.name = call.name
    output_dump.shorten(body, call.session_id, options.limits)
    if call.name ~= "read_file" or not options.file_replies then
      return envelope.emit_as(name, nil, body)
    end
    if mag_lost then return end
    options.file_replies.leave(name, { kind = tool_protocol.pending_result_kind, id = body.id,
      failed = tool_protocol.has_error(body) }, body)
  end

  local function publish(body)
    local file_call = body.kind == tool_protocol.result.kind and file_calls[body.id]
    if not file_call then return envelope.emit_as(name, nil, body) end
    file_calls[body.id] = nil
    publish_file_result(file_call, body)
  end

  writes = options.prepared_writes and require("libs.basic-tools.write-continuation").new {
    name = name, gate = gate, cwd = options.prepared_writes.cwd, decide = options.prepared_writes.decide,
    own_folder = options.prepared_writes.own_folder,
    send = function(line) return plugin.send(line) end,
    cancel = function(id) source.cancel { id = id } end,
  }
  source = tool.source { name = name, emit = publish, tools = require("libs.basic-tools").tools {
    max_read_bytes = options.limits.result_bytes, invoke = invoke, cancel = cancel,
    decide_write = writes and writes.assess or options.decide_write,
    decide_own_write = writes and options.prepared_writes.own_folder and writes.assess,
  } }

  -- === File calls of MAG ===

  local last_sequence, dispatches = 0, {}

  local function dispatch_file_calls()
    while dispatches[1] and dispatches[1].ready do
      local body = table.remove(dispatches, 1).body
      if file_calls[body.id] then -- MAG can have left it while it waited
        source.invoke(body)
        if writes then writes.abandon(body.id) end
        if not body.subscribed then
          source.cancel(body)
          file_calls[body.id] = nil
        end
      end
    end
  end

  local FILE_TOOLS = { read_file = true, read_image = true, write_file = true }

  local function execute_file_call(body)
    local invocation = body.invocation
    if body.sequence <= last_sequence or not FILE_TOOLS[body.name]
        or invocation.actor_id ~= body.from or invocation.capability_id ~= body.id then return end
    last_sequence = body.sequence
    file_calls[body.id] = { name = body.name, subscribed = body.subscribed, session_id = invocation.session_id }
    local dispatch = { body = body, ready = false }
    dispatches[#dispatches + 1] = dispatch
    local function go_on()
      dispatch.ready = true
      dispatch_file_calls()
    end
    if not options.before_dispatch then return go_on() end
    options.before_dispatch({ id = body.id, from = body.from, invocation = invocation,
      operation = body.name, args = body.args }, go_on)
  end

  local function from_mag(body)
    if body.kind == name .. ".file.execute" then
      execute_file_call(body)
    elseif body.kind == name .. ".file.detach" and file_calls[body.id] then
      source.cancel(body)
      file_calls[body.id] = nil
    elseif body.kind == name .. ".file.abandon" and writes then
      writes.abandon(body.id)
    end
  end

  -- === The gate ===

  local gate_ready, program_ready = false, false

  local function from_gate(body)
    if body.kind == gate .. ".hello" then
      gate_ready = true
      if program_ready then source.advertise(gate) end
    end
    if writes and body.kind == "tool.file_allowed" then writes.allow(body.id) end
    if writes and body.kind == tool_protocol.result.kind then writes.settled(body.id) end
    source.receive(body)
    -- It was only asked about: once it is allowed, MAG executes it under the id of its own.
    if body.kind == name .. ".tool.prepare" and body.file_approval_id
        and not (writes and writes.owns(body.id)) then
      source.cancel(body)
    end
  end

  -- === The actor ===

  local function live_event(entry)
    if entry.origin ~= "step" or (entry.target ~= nil and entry.target ~= name) then return end
    local message = event.decode(entry)
    if message and message.decoded.type == "event" then return message end
  end

  plugin = program_of_actions {
    name = name, actions = options.actions,
    command = basic_tools_command(options.binary, options.limits, writes ~= nil),
    on_ready = function()
      if writes then writes.ready() end
      program_ready = true
      if gate_ready then source.advertise(gate) end
    end,
    on_line = writes and writes.answer,
    receive_msg = function(entry)
      local message = live_event(entry)
      if not message then return end
      local from = message.decoded.from
      if from == gate then return from_gate(message.body) end
      if from == "mag" then return from_mag(message.body) end
      if from == options.actions.name then return from_actions(message.body) end
    end,
  }

  -- Only this process's gate can be ready. A call that is older than this actor isn't done.
  function plugin.read_old(rows, saved_count)
    for i = saved_count + 1, #rows do
      local message = live_event(rows[i])
      if message and message.decoded.from == gate and message.kind == gate .. ".hello" then gate_ready = true end
    end
  end

  -- A program ended that others here depend on: this one, the gate or MAG.
  function plugin.dependency_lost(peer)
    if peer == "mag" then mag_lost = true end
    if writes then writes.lost(peer) end
  end

  plugin.source = source
  return plugin
end

return M
