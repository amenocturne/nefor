-- ChatGPT and the mock, which have no plugin with a client yet.
--
-- Their Lua is a translator: it turns the agent's messages into those of its program and
-- back. This file starts the program, reads and writes its lines, and makes of the
-- translator the client that `libs.compositors.provider` uses.
--
--   bus ──► to_plugin ──► translator.inbound ──► process
--   bus ◄── from_plugin ◄── translator.outbound ◄── process
--
-- TODO: delete this file and `openai-translator` once ChatGPT and the mock are plugins
-- like plugins/openai.

local chat_protocol = require("nefor.chat_protocol")
local session_protocol = require("nefor.session_protocol")
local tool_protocol = require("nefor.tool_protocol")
local invalid_setting = require("core.settings").invalid
local json_lines_plugin = require("libs.json-lines-plugin")
local agent_side = require("libs.compositors.provider").agent_side

local M = {}

local FINAL_EVENTS = { completed = true, failed = true, error = true }

-- `write(body)` and `send(body)` hand a message to the process; `send` is for one whose
-- sender expects no answer.
local function translated_client(translator, write, send)
  local kinds = translator.kinds
  local streams, compactions = {}, {} -- by request ID
  local listing -- whoever waits for the model list
  local client = { deliver = write }

  function client:stream(request, on_event)
    local invocation, own_tools = request.invocation, request.own_tools
    local id = invocation.request_id
    local native, failure = translator.complete({
      request_id = id,
      conversation_id = invocation.conversation_id,
      model = request.model,
      reasoning_effort = request.reasoning_effort,
      provider_options = invocation.provider_options,
      request_additions = request.additions,
      tools = invocation.tools,
      tool_specs = (invocation.tool_specs or #own_tools > 0) and nefor.json.mark_array(own_tools) or nil,
      output_schema = request.output_schema,
    }, request.context)
    local written
    if native then written, failure = write(native) end
    if written then
      streams[id] = on_event
    else
      on_event { kind = "failed", conversation_id = invocation.conversation_id, error = failure, message = failure.message }
    end
    return { cancel = function() send(translator.cancel_completion(id)) end }
  end

  function client:models(reply)
    listing = reply
    local ok, refused = write { kind = kinds.models_list_requested }
    if not ok then
      listing = nil
      reply(nil, refused)
    end
  end

  if translator.compaction_capability().kind == "supported" then
    function client:compact(input, on_event)
      local id = input.request.request_id
      local native, failure = translator.compact_context(input)
      local written
      if native then written, failure = write(native) end
      if written then
        compactions[id] = { on_event = on_event, request = input.request }
      else
        on_event { kind = "failed", error = failure }
      end
      return { cancel = function()
        compactions[id] = nil
        send(translator.cancel_compaction(id))
      end }
    end
  end

  local function answered(body)
    local on_event = streams[body.request_id]
    if not on_event then return end
    if FINAL_EVENTS[body.event] then streams[body.request_id] = nil end
    body.kind = body.event
    on_event(body)
  end

  local function compacted(body)
    local running = compactions[body.request_id]
    if not running then return end
    compactions[body.request_id] = nil
    local checkpoint, failure = translator.compaction_checkpoint(body, running.request)
    running.on_event(checkpoint and { kind = "completed", checkpoint = checkpoint } or { kind = "failed", error = failure })
  end

  local function compaction_retried(body)
    local running = compactions[body.request_id]
    if running then running.on_event { kind = "retry", delay_ms = body.delay_ms, message = body.message } end
  end

  local function process_lost()
    local lost_streams, lost_compactions = streams, compactions
    streams, compactions = {}, {}
    if listing then listing(nil, { message = "The provider stopped before it listed its models" }) end
    for _, running in pairs(lost_compactions) do running.on_event { kind = "lost" } end
    for _, on_event in pairs(lost_streams) do on_event { kind = "lost" } end
  end

  return client, { answered = answered, compacted = compacted, compaction_retried = compaction_retried,
    listed = function() listing = nil end, process_lost = process_lost }
end

-- `command` starts the process. `opts` are those of `agent_side`, and:
--
--   translator            (name, { tool_gate }) -> the provider's translator.
--   selected_provider     () -> the provider an effort change is for when it
--                         names none.
--   tool_gate             the gate's name; required when the translator brings tools.
--   static_token          a credential the process gets once it is up.
function M.spawn_spec(name, command, opts)
  assert(type(name) == "string" and name ~= "", "provider.spawn_spec: name required")
  assert(type(command) == "table", "provider.spawn_spec: command must be a table")
  if type(opts.selected_provider) ~= "function" then
    return nil, invalid_setting("provider.spawn_spec: opts.selected_provider must be a function")
  end
  if type(opts.translator) ~= "function" then
    return nil, invalid_setting("provider.spawn_spec: opts.translator factory is required")
  end
  local spec
  local translator = opts.translator(name, { tool_gate = opts.tool_gate })
  local kinds, provider_tools = translator.kinds, translator.tool_source
  if provider_tools and not opts.tool_gate then
    return nil, invalid_setting("provider.spawn_spec: opts.tool_gate is required for provider-owned tools")
  end

  local function write(body)
    return spec.send { from = name, body = body }
  end

  local function send(native)
    local ok, err = write(native)
    -- A write to a process that is gone needs no line of its own: its exit is
    -- reported once and settles everything pending.
    if not ok and err.code ~= "unavailable" and err.code ~= "writer_closed" then
      nefor.log.error("provider: write refused", { provider = name, kind = native.kind,
        request_id = native.request_id or native.id, code = err.code, error = err.message })
    end
  end

  local client, replies = translated_client(translator, write, send)
  local side = agent_side(name, client, opts)
  local publish = side.publish

  -- The model the process was last told to use, until it confirms. It reports a
  -- refusal as an error that names no model, so only this tells what failed.
  local selecting

  local function selection_failed(message, outcome)
    publish(session_protocol.model_selection_failed { provider = name, model = selecting,
      error = message, outcome = outcome })
    selecting = nil
  end

  -- What to do with a message from the process, by kind. After a handler that
  -- returns true, and for any other kind, the translator says what the bus should
  -- hear of it, which can be nothing.
  local from_process = {}
  local function on(kind, handle)
    if kind then from_process[kind] = handle end
  end
  for kind, handle in pairs(side.accounts.from_process) do on(kind, handle) end
  on(kinds.completion_event, replies.answered)
  on(kinds.compaction_result, replies.compacted)
  on(kinds.compaction_retry, replies.compaction_retried)
  -- ChatGPT also lists its models unasked, after a login.
  on(kinds.models_listed, function(body)
    replies.listed()
    side.models_listed(body)
  end)
  on(kinds.models_list_failed, function(body)
    replies.listed()
    side.models_listed(nil, { message = body.message })
  end)
  on(kinds.ready, function()
    if opts.static_token then send { kind = kinds.auth_set, token = opts.static_token } end
  end)
  on(kinds.hello, function(body)
    -- Startup waits for the hello itself. The translator adds the model the
    -- process started with.
    publish(body)
    return true
  end)
  on(kinds.model_set_ack, function(body)
    -- A confirmation of an earlier choice says nothing about the latest.
    if body.model ~= selecting then return end
    selecting = nil
    return true
  end)
  on(kinds.turn_error, function(body)
    if selecting then return selection_failed(body.message) end
    nefor.log.warn("provider: a command was refused", { provider = name, error = body.message })
  end)

  local function from_plugin(envs)
    for _, env in ipairs(envs) do
      local handle = from_process[env.body.kind]
      if not handle or handle(env.body) then
        local public = translator.outbound(env)
        if public then publish(public) end
      end
    end
  end

  -- The translator sees every message, and passes on what its process understands.
  local function forward(env)
    local body = env.body
    if provider_tools and body.kind == opts.tool_gate .. ".hello" then
      provider_tools.advertise(opts.tool_gate)
    elseif body.kind == session_protocol.reasoning_selected.kind then
      -- A change that names no provider is for the selected one.
      body.provider = body.provider or opts.selected_provider()
    end
    local native = translator.inbound(env)
    if not native then return end
    if native.kind == kinds.model_set then
      selecting = native.model
      local ok, err = write(native)
      if not ok then selection_failed(err.message) end
    elseif native.kind == kinds.models_list_requested then
      local ok, err = write(native)
      if not ok then publish(chat_protocol.models_list_failed { provider = name, message = err.message }) end
    elseif native.kind == kinds.web_request then
      local ok, err = write(native)
      if not ok then provider_tools.result(native.id, { error = err.message }) end
    else
      send(native)
    end
  end

  local function to_plugin(envs)
    for _, env in ipairs(envs) do
      side.handle(env.body)
      forward(env)
    end
  end

  spec = {
    name = name,
    command = command,
    source = provider_tools,
    compaction_capability = side.compaction_capability,
    from_plugin = from_plugin,
    to_plugin = to_plugin,
    read = side.read,
    read_old = side.read_old,
    process_lost = function(peer)
      if peer ~= name then return end
      side.accounts.process_lost()
      if selecting then selection_failed("Provider model selection delivery failed", "unknown") end
      replies.process_lost()
    end,
    _internals = { open_requests = side.open_requests, accounts = side.accounts },
  }
  return spec
end

-- Rows only the actors that own them read: pending-result markers and recorded
-- instruction memory.
local owner_only = {
  [require("nefor.action_protocol").pending_result_kind] = true,
  [tool_protocol.pending_result_kind] = true,
  [tool_protocol.instruction_memory_recorded.kind] = true,
}

-- The actor for the process, which speaks JSON lines (`libs.json-lines-plugin`): it
-- reads `{ from, body }` lines and writes one message body per line. Its ready line
-- needs no announcement, because the process says hello on the bus itself.
function M.json_lines(spec)
  local name = spec.name
  local plugin = json_lines_plugin.new {
    name = name, command = spec.command,
    on_ready = function() end,
    on_line = function(body) spec.from_plugin { { type = "event", from = name, body = body } } end,
    receive_msg = function(entry)
      local body, from = spec.read(entry)
      if body and not owner_only[body.kind] then
        spec.to_plugin { { type = "event", from = from, body = body } }
      end
    end,
  }
  plugin.read_old = spec.read_old
  plugin.source = spec.source
  plugin.compaction_capability = spec.compaction_capability
  spec.send = plugin.send
  plugin.process_lost = spec.process_lost
  return plugin
end

return M
