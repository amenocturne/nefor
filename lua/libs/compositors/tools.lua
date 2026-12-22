-- lua/libs/compositors/tools.lua — engine-side actors for the tools domain.
-- Wraps the approval gate and builds tool sources backed by actions.

local action_protocol = require("nefor.action_protocol")
local private_replies = require("libs.actions.private-replies")
local graph_protocol = require("nefor.graph_protocol")
local tool_display = require("nefor.tool_display")
local tool_protocol = require("nefor.tool_protocol")
local session_protocol = require("nefor.session_protocol")
local envelope     = require("core.envelope")
local event = require("core.event")
local replay = require("libs.sessions.replay")
local gate_lib         = require("tool-gate")
local tool             = require("libs.tool")
local chat_emitter     = require("libs.chat-emitter")
local mag_run_bindings = require("libs.mag-run-bindings")

local instruction_files = require("libs.instruction-files")
local json_lines_plugin = require("libs.json-lines-plugin")
-- The error a capability call settles with when its result line could not be handled.
local unhandled_result = "Capability result could not be handled: "

local settings = require("core.settings")
local required_string = settings.required_string
local M = {}

-- The gate speaks JSON lines. This actor reads the bus for it: each line to
-- the gate is one bus message and its sender, `{ from, body }`. Each line from
-- the gate is the body of one message, published here under the gate's name.
-- The gate writes `{"ready":true}` first; the actor announces it as
-- `<gate>.hello`.
--
-- ## Lines from the gate
--
--   * On `tool.result`: when the output exceeds the inline budget,
--     dump-to-file via the plugin lib's `maybe_dump_output` (full
--     payload to disk, summary in `body.output`), then publish the
--     (possibly rewritten) body.
--   * Otherwise: publish verbatim.
--
-- ## Lines to the gate
--
--   * Skip the gate's own messages and action transport.
--   * On private `<gate>.tools.advertise`: validate displays before
--     recording context metadata and forwarding the advertisement.
--   * On outbound `<gate>.tool.invoke`: derive normalized folders via
--     this actor's context registry and emit any not-yet-shown
--     dedicated instruction notices before forwarding. Authoritative
--     structured MAG provenance is mandatory; invalid scope logs a
--     non-content warning and suppresses only the notice.
--   * Then forward the message to the gate.
function M.gate_spec(gate_name, command, opts)
  opts = opts or {}
  local _, gate_err = required_string(gate_name, "tools.gate_spec gate name")
  if gate_err then return nil, gate_err end
  if type(command) ~= "table" then
    error("tools.gate_spec: command must be a table, got " .. type(command))
  end

  local instruction_cwd, cwd_err = required_string(opts.instruction_cwd, "tools.gate_spec instruction_cwd")
  if cwd_err then return nil, cwd_err end
  local active_session, retired_session_id
  local seeded_memory = {}
  local pending_memory
  local git = opts.instruction_actions and require("libs.instruction-files.git-root").new {
    caller = gate_name, actions = opts.instruction_actions,
  }
  local instructions = instruction_files.new { git_root_query = git and git.query, record_memory = function(principal, kind, path, scope)
    -- Subagent identity is a live run identity, not a session-wide principal.
    -- Do not let a failed opening leave even a local mark that would suppress
    -- the durable observation on a later successful retry of the same session.
    if retired_session_id and principal == "lead:" .. retired_session_id then return false end
    if not active_session or principal ~= "lead:" .. active_session.session_id then return true end
    local sent, err = envelope.checked_emit_as(gate_name, nil, tool_protocol.instruction_memory_recorded {
      session_id = active_session.session_id, observation = kind, path = path, scope = scope,
    })
    if not sent then
      nefor.log.warn("tool-gate: could not record instruction observation", { error = tostring(err) })
      return false
    end
    return true
  end }

  local function adopt_memory(body)
    instructions.restore_memory("lead:" .. body.session_id, body.observation, body.path, body.scope)
  end

  local function receive_memory(entry)
    local decoded = event.decode(entry)
    if not decoded then return end
    local env, body = decoded.decoded, decoded.body
    local historical = entry.historical
    local control = replay.bus_control(entry, env)
    if not historical and control == session_protocol.session_start.kind then
      active_session, retired_session_id = body, nil
      pending_memory = nil
      if body.from_resume == true then
        -- Only the recorder's successful import activation claims the seed.
        local records = body.from_import == true and seeded_memory or {}
        pending_memory = { opening = body, records = records }
        if body.from_import == true then seeded_memory = {} end
      end
    elseif not historical and control == session_protocol.session_end.kind and replay.same_session(active_session, body) then
      active_session, pending_memory = nil, nil
    elseif not historical and pending_memory and control == session_protocol.resume_ended.kind
        and replay.same_opening(pending_memory.opening, body) then
      for _, record in ipairs(pending_memory.records) do
        if record.session_id == body.session_id then adopt_memory(record) end
      end
      pending_memory = nil
    elseif not historical and pending_memory and control == session_protocol.transition_failed.kind
        and replay.retires_opening(pending_memory.opening, body) then
      active_session, pending_memory, retired_session_id = nil, nil, body.session_id
    elseif historical and replay.broadcast_step(entry) and env.type == "event" and env.from == gate_name
        and body.kind == tool_protocol.instruction_memory_recorded.kind and type(body.session_id) == "string" then
      seeded_memory[#seeded_memory + 1] = body
    end
  end
  local translator = gate_lib.translator(gate_name)
  local run_bindings = mag_run_bindings.new()

  instructions.record_tool_contexts_from_advertise { tools = opts.action_contexts }

  local function report_scope_error(err)
    if err then nefor.log.warn("Instruction scope query failed", { kind = err.kind, error = err.message }) end
  end

  local function publish_scope(body, operation, live, done)
    done = done or function() end
    local invocation = body.invocation
    if not (opts.publish_action_scope and type(body.kind) == "string"
        and invocation and invocation.conversation_id) then
      return done()
    end
    do
      local seen = {}
      local folders = instructions.folders_for_tool_call(operation, body.args, nefor.engine.cwd())
      local function publish(root)
        if seen[root] then return end
        seen[root] = true
        translator.publish(tool_protocol.action_scope_entered { root = root, invocation = invocation }, nil)
      end
      if not git then
        for _, folder in ipairs(folders) do publish(instruction_files.resolve_scope(folder, nil, instruction_cwd)) end
        return done()
      end
      local function step(i)
        if not folders[i] or not live() then return done() end
        instructions.resolve_scope_deferred(folders[i], nil, instruction_cwd, function(scope, err)
          if err then report_scope_error(err); return done() end
          if not live() then return done() end
          publish(scope.root)
          return step(i + 1)
        end)
      end
      step(1)
    end
  end

  local function still_live(invocation)
    local session = active_session
    return function()
      return session == active_session and run_bindings.validate(invocation)
    end
  end

  local function observe_tool_dispatch(body)
    if tool_protocol.has_addressed_kind(body.kind, tool_protocol.invoke) then
      publish_scope(body, body.name, still_live(body.invocation))
    end
  end

  -- `done`, when given, runs once the reminders and scope facts are published
  -- (or given up), so the caller can hold the effect until then.
  local function observe_action_scope(env, done)
    done = done or function() end
    local body = env.body
    local invocation = body.invocation
    if type(invocation) ~= "table" or invocation.actor_id ~= body.from
        or invocation.capability_id ~= body.id or not run_bindings.validate(invocation) then return done() end
    local emitter = chat_emitter.instruction(invocation, function(event_body) envelope.emit(nil, event_body) end)
    if git then
      local live = still_live(invocation)
      return instructions.emit_reminders_deferred(body.operation, body.args, emitter, instruction_cwd, live,
        function(_, err)
          report_scope_error(err)
          if not err and live() then return publish_scope(body, body.operation, live, done) end
          return done()
        end)
    end
    local ok, err = pcall(instructions.emit_reminders_for_tool_call, body.operation, body.args, emitter, instruction_cwd)
    if not ok then nefor.log.warn("Action instruction reminder failed", { error = tostring(err) }) end
    publish_scope(body, body.operation, nil, done)
  end

  local function publish_line(body)
    -- Dump-to-file swap for outputs past the inline budget. Returns
    -- the original body when below budget or on dump failure. The
    -- (possibly rewritten) body is published so consumers (the mag
    -- bridge, agentic-loop's transcript tap) see it.
    if body.kind == translator.kinds.tool_result then
      translator.publish(gate_lib.maybe_dump_output(body, nil), nil)
      return
    end
    observe_tool_dispatch(body)
    translator.publish(body, nil)
  end

  -- What the gate reads. Other rows, such as a file source's private
  -- execution rows, stay off its input.
  local read_by_gate = {
    [translator.kinds.tool_advertise] = true,
    [translator.kinds.outbound_tool_invoke] = true,
    [tool_protocol.addressed(gate_name, tool_protocol.cancel).kind] = true,
    [tool_protocol.set_mode.kind] = true,
    [tool_protocol.prepared.kind] = true,
    [tool_protocol.stream.kind] = true,
    [tool_protocol.result.kind] = true,
    [require("nefor.approval_protocol").permission_decided.kind] = true,
    ["tool.file_source_lost"] = true,
  }

  local plugin
  local function forward(env)
    if not read_by_gate[env.body.kind] then return end
    local delivered, fault = plugin.send { from = env.from, body = env.body }
    if delivered then return end
    -- Once the gate has stopped, its process observation reports the loss.
    local kind = nefor.engine.error_kind(fault)
    if kind == "writer_closed" or kind == "unavailable" then return end
    error(fault, 0)
  end

  local function before_forward(env, done)
    if type(env.body) == "table" and env.body.kind == graph_protocol.run_started.kind then
      run_bindings.bind(env.body, env.from)
    end
    if type(env.body) == "table" and env.body.kind == translator.kinds.tool_advertise then
      gate_lib.record_tool_contexts_from_advertise(instructions, env.body)
    end
    local invocation = type(env.body) == "table" and env.body.invocation or nil
    if env.from ~= "mag" or (type(invocation) == "table" and (
        invocation.actor_id ~= env.body.from
        or invocation.capability_id ~= env.body.id
        or not run_bindings.validate(invocation))) then
      invocation = nil
    end
    local emitter = chat_emitter.instruction(invocation, function(body) envelope.emit(nil, body) end)
    if not emitter.valid() and type(env.body) == "table" and env.body.kind == translator.kinds.tool_invoke then
      nefor.log.warn("tool-gate: instruction notice suppressed for invalid scope", {
        tool = env.body.name, reason = emitter.validation_error(),
      })
    end
    if not git then
      gate_lib.agents_md_emit_for_invoke(instructions, translator, env, emitter, instruction_cwd)
    elseif translator.is_outbound_tool_invoke(env) and emitter.valid() then
      return instructions.emit_reminders_deferred(env.body.name, env.body.args, emitter, instruction_cwd,
        still_live(invocation), function(_, err)
          report_scope_error(err)
          done()
        end)
    end
    done()
  end

  local queue, first, last = {}, 1, 0
  local flushing, waiting = false, false
  local function flush()
    if flushing then return end
    flushing = true
    while not waiting and first <= last do
      local env = queue[first]
      queue[first], first = nil, first + 1
      waiting = true
      local finished = false
      local function finish()
        if finished then return end
        finished, waiting = true, false
        local ok, err = pcall(forward, env)
        if not ok then nefor.log.warn("tool-gate: delivery failed", { error = tostring(err) }) end
        flush()
      end
      local ok, err = pcall(before_forward, env, finish)
      if not ok then
        nefor.log.warn("tool-gate: before_forward failed", { error = tostring(err) })
        finish()
      end
    end
    if first > last then first, last = 1, 0 end
    flushing = false
  end

  local function to_gate(env)
    local body = env.body
    if body.kind == translator.kinds.tool_advertise and type(body.tools) == "table" then
      for _, advertised in ipairs(body.tools) do
        if type(advertised) == "table" then
          local ok, err = tool_display.validate(advertised.display)
          if not ok then
            return publish_line(tool_protocol.result {
              id = body.id, source = body.source, name = advertised.name,
              error = "Invalid display for " .. tostring(advertised.name) .. ": " .. err,
            })
          end
        end
      end
    end
    if git then
      last = last + 1
      queue[last] = env
      flush()
    else
      before_forward(env, function()
        local ok, err = pcall(forward, env)
        if not ok then nefor.log.warn("tool-gate: delivery failed", { error = tostring(err) }) end
      end)
    end
  end

  -- Every live row another actor publishes, including those before the gate
  -- is ready: the process reads them in order once it starts reading.
  local function receive(entry, before_attachment)
    receive_memory(entry)
    if git then git.receive_msg(entry, before_attachment) end
    if entry.origin ~= "step" or entry.historical
        or (entry.target ~= nil and entry.target ~= gate_name) then return end
    local ev = event.decode(entry)
    if not ev or ev.decoded.type ~= "event" or ev.decoded.from == gate_name
        or not (read_by_gate[ev.kind] or ev.kind == graph_protocol.run_started.kind) then return end
    to_gate { type = "event", from = ev.decoded.from, body = ev.body }
  end

  plugin = json_lines_plugin.new {
    name = gate_name, command = command,
    on_ready = function() translator.publish({ kind = translator.kinds.hello }, nil) end,
    on_line = publish_line,
    on_failed = function(id, message)
      translator.publish(tool_protocol.result { id = id, error = "Tool gate line could not be handled: " .. message }, nil)
    end,
    receive_msg = receive,
  }
  plugin.read_imported = true
  plugin.observe_action_scope = observe_action_scope
  plugin.resolve_instruction_scope = instructions.resolve_scope_deferred
  -- A message for the gate alone, not published on the bus. It waits behind
  -- the rows held for instruction discovery.
  plugin.deliver = function(from, body) to_gate { type = "event", from = from, body = body } end
  return plugin
end

-- The plugin speaks JSON lines: Actions requests `{ id, operation, args }` go to
-- it and its `{ id, output | error }` results and `{ id, stream, text }`
-- previews go back to Actions; prepared writes use the same lines. The tools
-- are advertised to the gate once both are ready, and the plugin is announced
-- on the bus as `<name>.hello`. Execution is exclusively an action request.
function M.capability_tools_spec(opts)
  if type(opts) ~= "table" then error("tools.capability_tools_spec: options must be a table", 2) end
  local on_capability_lost = opts.on_capability_lost
  if type(on_capability_lost) ~= "function" then
    return nil, settings.invalid("tools.capability_tools_spec: on_capability_lost must be a function")
  end
  local name, command, gate = opts.name, opts.command, opts.gate
  local actions = assert(opts.actions, "Missing actions actor")
  if type(name) ~= "string" or name == "" then
    error("tools.capability_tools_spec: name must be a non-empty string", 2)
  end
  if type(command) ~= "table" then error("tools.capability_tools_spec: command must be a table", 2) end
  if type(gate) ~= "string" or gate == "" then
    error("tools.capability_tools_spec: gate must be a non-empty string", 2)
  end
  if type(opts.tools) ~= "function" then
    error("tools.capability_tools_spec: tools must be a function(capability)", 2)
  end

  -- The Lua tool source survives a native backend exit and still owes the gate a reply.
  local action_image = require("libs.action-image")
  local requester = envelope.next_id(name .. "-tool-source")
  local file_subscribers, last_file_dispatch = {}, 0
  local result_transport, result_slots = opts.private_file_result_transport, {}
  -- A private read reply that cannot reach MAG leaves MAG's run waiting on
  -- it: detach MAG like a lost dependency and let the owner settle its runs.
  local dependency_lost
  local private_reply_lost = opts.on_private_file_reply_lost
  local function private_failure()
    dependency_lost("mag")
    if private_reply_lost then private_reply_lost()
    else on_capability_lost(name, "Private tool reply authority unavailable; accepted outcomes are unknown") end
  end
  local by_action, by_call, private_calls = {}, {}, {}
  local private = actions.private_reply_binding(envelope.next_id(name .. "-private-read-source"))
  local function detach(call)
    local id = by_call[call.id]
    if not id then return end
    by_call[call.id], by_action[id] = nil, nil
    if private_calls[id] then
      private_calls[id] = nil
      private.detach(id)
    end
    return id
  end

  local plugin
  local writes = opts.prepared_writes and require('libs.basic-tools.write-continuation').new(name,
    opts.prepared_writes, on_capability_lost, function(line) return plugin.send(line) end)
  local source
  -- MAG file dispatches waiting for their instruction scope, in sequence order.
  local file_dispatches = {}
  local function run_file_dispatch(body)
    -- A dispatch detached while it waited has no subscriber left to serve.
    if file_subscribers[body.id] == nil then return end
    source.invoke(body)
    if writes and body.name == 'write_file' then writes.abandon(body.id) end
    if not body.subscribed and file_subscribers[body.id] ~= nil then
      source.cancel(body)
      file_subscribers[body.id] = nil
    end
  end
  local function run_file_dispatches()
    while file_dispatches[1] and file_dispatches[1].ready do
      run_file_dispatch(table.remove(file_dispatches, 1).body)
    end
  end
  local capability = {}
  if writes then
    capability.assess_write = function(args, call)
      return writes.assess(args, call, source, opts.prepared_writes.decide)
    end
  end
  function capability.invoke(call, operation, args)
    if writes and operation == 'write_file' then return writes.execute(call, args) end
    -- A replacement tool call may be admitted before a queued reply for its
    -- predecessor is consumed. Never reuse that predecessor's action id.
    local id = envelope.next_id("routed-action")
    by_call[call.id], by_action[id] = id, call
    local request = action_protocol.request {
      id = id, executor = actions.name, operation = operation, args = args,
      image_reference = operation == "read_image" or nil,
      tool_source = operation == "read_image" and { name = name, id = call.id } or nil,
    }
    if operation == "read_file" and file_subscribers[call.id] ~= nil then
      private_calls[id] = true
      local subscribed = file_subscribers[call.id] ~= false
      if private.request(request, subscribed) then return end
      if not subscribed then
        on_capability_lost(name, "Approved capability execution could not be published")
      end
    elseif envelope.checked_emit_as(requester, nil, request) then return end
    detach(call)
    call.err("Capability invocation publication failed; prior effects are unknown")
  end
  function capability.cancel(call)
    local id = detach(call)
    if not id or file_subscribers[call.id] ~= nil then return end
    if not envelope.checked_emit_as(requester, nil, action_protocol.cancel {
      id = id, executor = actions.name,
    }) then
      on_capability_lost(name, "Capability cancellation publication failed; accepted outcomes are unknown")
    end
  end

  local function publish(body)
    if tool_protocol.result.kind == body.kind and file_subscribers[body.id] ~= nil then
      local subscriber = file_subscribers[body.id]
      file_subscribers[body.id] = nil
      if not subscriber then return end
      body.name = subscriber
      body = gate_lib.maybe_dump_output(body, nil)
      local slot = result_slots[body.id]
      if slot then
        result_slots[body.id] = nil
        if not result_transport.publish(slot, body) then
          private_failure()
        end
        return
      end
    end
    local admitted = envelope.checked_emit_as(name, nil, body)
    if admitted then return end
    if body.kind == tool_protocol.prepared.kind then
      -- The gate accepts a terminal result while still waiting for preparation.
      source.result(body.id, { error_code = "output_rejected",
        error = "Capability preparation response publication failed" })
      return
    end
    local call = by_action[by_call[body.id]]
    if call and body.kind == tool_protocol.stream.kind then capability.cancel(call) end
    if body.kind == tool_protocol.stream.kind then
      source.result(body.id, { error_code = "output_rejected",
        error = "Capability stream publication failed; prior effects are unknown" })
      return
    end
    if body.kind ~= tool_protocol.result.kind then error({ kind = "tool_output_unavailable" }, 0) end
    local fallback = envelope.checked_emit_as(name, nil, tool_protocol.result {
      id = body.id, error_code = "output_rejected",
      error = "Capability response publication failed; prior effects are unknown",
    })
    if not fallback then
      on_capability_lost(name,
        "Capability response authority unavailable; accepted outcomes are unknown")
    end
  end
  source = tool.source { name = name, tools = opts.tools(capability), emit = publish }
  if result_transport then
    result_transport.bind_source(function()
      -- MAG is gone, not basic-tools. Detach waiters without sending a
      -- cancel to the backend or retracting already approved execution.
      for id in pairs(result_slots) do
        result_slots[id] = nil
        source.cancel { id = id }
        file_subscribers[id] = nil
      end
    end)
  end

  dependency_lost = function(peer)
    if result_transport and peer == "mag" then result_transport.disconnect() end
    if writes then writes.loss(peer, gate) end
  end

  local gate_ready, plugin_ready = false, false
  local cancel_kind = tool_protocol.addressed(name, tool_protocol.cancel).kind
  local function receive(entry, before_attachment)
    if entry.origin ~= "step" or (entry.target ~= nil and entry.target ~= name) then return end
    local ev = event.decode(entry)
    if not ev or ev.decoded.type ~= "event" then return end
    local body, from = ev.body, ev.decoded.from
    if from == gate and body.kind == gate .. ".hello" and not entry.historical then
      gate_ready = true
      if plugin_ready then source.advertise(gate) end
    end
    if before_attachment or entry.historical then return end
    if writes and from == gate then
      if body.kind == 'tool.file_allowed' then writes.allowed(body.id) end
      if body.kind == tool_protocol.result.kind then writes.terminal(body.id) end
    end
    if from == 'mag' then
      if writes and body.kind == name .. '.file.abandon' then writes.abandon(body.id); return end
      if body.kind == name .. ".file.detach" then
        local id = body.id
        if file_subscribers[id] ~= nil then
          local slot = result_slots[id]
          result_slots[id] = nil
          if slot then result_transport.cancel(slot) end
          source.cancel(body) -- Detach from the action without stopping it.
          file_subscribers[id] = nil
        end
        return
      end
      if body.kind == name .. ".file.execute" then
        local sequence = math.tointeger(body.sequence)
        local invocation = body.invocation
        if not sequence or sequence <= last_file_dispatch or type(body.id) ~= "string"
            or type(invocation) ~= "table" or invocation.actor_id ~= body.from
            or invocation.capability_id ~= body.id
            or (body.name ~= "read_file" and body.name ~= "read_image" and body.name ~= "write_file") then return end
        last_file_dispatch = sequence
        if result_transport and body.name == "read_file" and body.subscribed == true then
          if file_subscribers[body.id] ~= nil or by_call[body.id] then return end
          result_slots[body.id] = result_transport.reserve(body.id, body.name)
          if not result_slots[body.id] then
            private_failure()
            return
          end
        end
        file_subscribers[body.id] = body.subscribed == true and body.name or false
        local item = { body = body }
        file_dispatches[#file_dispatches + 1] = item
        if opts.observe_file_dispatch then
          -- Instruction scope facts precede the file effect, as they did when
          -- scope resolution was synchronous. Dispatches stay in MAG's order.
          local ok, err = pcall(opts.observe_file_dispatch, { body = { kind = body.kind, id = body.id,
            from = body.from, invocation = body.invocation, operation = body.name, args = body.args } },
            function() item.ready = true; run_file_dispatches() end)
          if not ok then
            nefor.log.warn("File instruction scope observation failed", { error = tostring(err) })
            item.ready = true
          end
        else
          item.ready = true
        end
        run_file_dispatches()
        return
      end
    end
    if from == gate then
      if body.kind == name .. ".tool.prepare" and body.file_approval_id then
        source.prepare(body)
        -- The gate replies under the outer id instead of canceling this assessment.
        -- Only a continuation that owns it can release it later.
        if not (writes and writes.owns_assessment(body.id)) then source.cancel(body) end
        return
      end
      -- The gate cannot replace a running routed call, including with a new prepare.
      if body.kind == cancel_kind or not by_call[body.id] then source.receive(body) end
      return
    end
    if from ~= actions.name then return end
    if body.kind == private_replies.marker then
      if type(body.token) ~= "string" then return end
      body = private.take(entry, body.token)
      if not body or not private_calls[body.id] then return end
    elseif body.caller ~= requester or private_calls[body.id] then return end
    local call = by_action[body.id]
    if not call then return end
    if body.kind == action_protocol.result.kind then
      detach(call)
      if body.error_code then
        source.result(call.id, { error = body.error, error_code = body.error_code })
      elseif tool_protocol.has_error(body) then call.err(body.error)
      elseif body.image_occurrence then
        call.ok(action_image.reference(body.output, body.image_occurrence))
      else call.ok(body.output) end
    elseif body.kind == action_protocol.stream.kind then
      call.stream(body.stream, body.text, { skipped_bytes = body.skipped_bytes })
    end
  end

  local backend
  plugin = json_lines_plugin.new {
    name = name, command = command,
    on_ready = function()
      if writes then writes.ready() end
      if not backend.ready() then return end
      plugin_ready = true
      if gate_ready then source.advertise(gate) end
      envelope.emit_as(name, nil, { kind = name .. ".hello" })
    end,
    on_line = function(line)
      if writes and writes.ingress(line) then return end
      if line.stream ~= nil then backend.stream(line.id, line) else backend.result(line.id, line) end
    end,
    on_failed = function(id, message) backend.result(id, { error = unhandled_result .. message }) end,
    receive_msg = receive,
  }
  backend = actions.attach_peer(name, {
    invoke = function(id, operation, args)
      return plugin.send { id = id, operation = operation, args = args }
    end,
    cancel = function(id)
      local delivered, fault = plugin.send { id = id, operation = "capability.cancel" }
      return delivered, fault
    end,
  })
  plugin.source = source
  plugin.dependency_lost = dependency_lost
  return plugin
end

function M.basic_actor_spec(options)
  options = options or {}
  local max_read_bytes = type(options.max_read_bytes) == "number"
    and math.tointeger(options.max_read_bytes) or nil
  if max_read_bytes == nil or max_read_bytes < 1 then
    error("tools.basic_actor_spec: max_read_bytes must be a positive integer")
  end
  local binary, binary_err = required_string(options.binary, "tools.basic_actor_spec binary")
  if binary_err then return nil, binary_err end
  local gate, gate_err = required_string(options.gate, "tools.basic_actor_spec gate")
  if gate_err then return nil, gate_err end
  local command = { binary, '--read-file-max-bytes', tostring(max_read_bytes) }
  if options.prepared_writes then
    command[#command + 1] = '--prepared-writes-only'
  end
  return M.capability_tools_spec {
    name = 'basic-tools', command = command,
    prepared_writes = options.prepared_writes,
    gate = gate,
    private_file_result_transport = options.private_file_result_transport,
    on_private_file_reply_lost = options.on_private_file_reply_lost,
    observe_file_dispatch = options.observe_file_dispatch,
    on_capability_lost = options.on_capability_lost,
    actions = options.actions,
    tools = function(capability)
      return require("libs.basic-tools").tools {
        max_read_bytes = max_read_bytes,
        invoke = capability.invoke,
        cancel = capability.cancel,
        decide_write = capability.assess_write or options.decide_write,
      }
    end,
  }
end

-- git-worktree speaks JSON lines: `{ id, operation, args }` in, `{ id, output }`
-- out. Actions sends it work; this actor carries the replies back to Actions
-- and announces the plugin on the bus once it is ready.
function M.git_worktree_actor_spec(options)
  local binary, err = required_string(options.binary, "tools.git_worktree_actor_spec binary")
  if err then return nil, err end
  local name = "git-worktree"
  local backend
  local plugin = json_lines_plugin.new {
    name = name, command = { binary },
    on_ready = function()
      if backend.ready() then envelope.emit_as(name, nil, { kind = name .. ".hello" }) end
    end,
    on_line = function(line) backend.result(line.id, { output = line.output }) end,
    on_failed = function(id, message) backend.result(id, { error = unhandled_result .. message }) end,
  }
  backend = options.actions.attach_peer(name, {
    invoke = function(id, operation, args)
      return plugin.send { id = id, operation = operation, args = args }
    end,
  })
  return plugin
end

return M
