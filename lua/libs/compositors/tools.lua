-- lua/libs/compositors/tools.lua — engine-side actors for the tools domain.
-- Exposes two spawn specs:
--
--   tools.gate_spec(gate_name, command, { instruction_cwd = ... })
--     Wraps the tool-gate Rust binary. Threads the plugin lib's
--     translation primitives with the dump-to-file swap and AGENTS.md
--     emission ordering.
--
--   tools.capability_tools_spec { name, command, gate, on_capability_lost, tools }
--     Wraps a capability-provider binary as a tool source: Lua tool
--     definitions (`libs.tool`) are advertised to the gate under the actor
--     name, calls are prepared, decided and validated in Lua, and `execute` reaches the binary
--     through `<name>.capability.invoke` / `<name>.capability.cancel`.
--
--   tools.basic_actor_spec { binary = path, max_read_bytes = N, gate = "tool-gate",
--                            classify_command = f, classify_argv = f, decide_write = d }
--     The basic-tools capability binary with the `libs.basic-tools` tools.
--     The composition must supply the read_file maximum explicitly, and the
--     command classification its command tools decide from
--     (`libs.tool-validator`'s `classify_command` / `classify_argv`).
--
--   tools.git_worktree_actor_spec { binary = path, gate = "tool-gate", decide_create = d, decide_open = d }
--     The git-worktree capability binary with the `libs.git-worktree` tools,
--     used by MAG's worktree factories.

local json = nefor.json

local graph_protocol = require("nefor.graph_protocol")
local tool_protocol = require("nefor.tool_protocol")
local actor        = require("core.actor")
local envelope     = require("core.envelope")
local gate_lib         = require("tool-gate")
local tool             = require("libs.tool")
local chat_emitter     = require("libs.chat-emitter")
local mag_run_bindings = require("libs.mag-run-bindings")

local instruction_files = require("libs.instruction-files")

local settings = require("core.settings")
local required_string = settings.required_string
local M = {}

-- ## from_plugin (binary → bus)
--
--   * On `<gate>.hello`: republish the hello.
--   * On `tool.result`: when the output exceeds the inline budget,
--     dump-to-file via the plugin lib's `maybe_dump_output` (full
--     payload to disk, summary in `body.output`), then republish the
--     (possibly rewritten) body.
--   * Otherwise: republish verbatim.
--
-- ## to_plugin (bus → binary)
--
--   * Skip self-emissions and envelopes flagged `env.replay`.
--   * On private `<gate>.tools.advertise`: record internal tool context
--     metadata before forwarding it to the binary.
--   * On outbound `<gate>.tool.invoke`: derive normalized folders via
--     this wrapper's context registry and emit any not-yet-shown
--     dedicated instruction notices before forwarding. Authoritative
--     structured MAG provenance is mandatory; invalid scope logs a
--     non-content warning and suppresses only the notice.
--   * Then forward the envelope verbatim to the binary's stdin.
function M.gate_spec(gate_name, command, opts)
  opts = opts or {}
  local _, gate_err = required_string(gate_name, "tools.gate_spec gate name")
  if gate_err then return nil, gate_err end
  if type(command) ~= "table" then
    error("tools.gate_spec: command must be a table, got " .. type(command))
  end

  local instruction_cwd, cwd_err = required_string(opts.instruction_cwd, "tools.gate_spec instruction_cwd")
  if cwd_err then return nil, cwd_err end
  local instructions = instruction_files.new()
  local translator = gate_lib.translator(gate_name)
  local run_bindings = mag_run_bindings.new()

  -- Per-envelope inbound logic. Pulled into a local so the batched
  -- from_plugin loop reads as a one-liner.
  local function handle_inbound(env)
    if env.type ~= "event" or type(env.body) ~= "table" then
      translator.publish(env.body, nil)
      return
    end

    -- Dump-to-file swap for outputs past the inline budget. Returns
    -- the original body when below budget or on dump failure. The
    -- (possibly rewritten) body is republished so consumers (the mag
    -- bridge, agentic-loop's transcript tap) see it.
    if translator.is_tool_result(env) then
      translator.publish(gate_lib.maybe_dump_output(env.body, nil), nil)
      return
    end

    -- Observe the source dispatch, not the initial request: rejected calls
    -- and calls still awaiting approval have not entered the project.
    local body = env.body
    local invocation = body.invocation
    if opts.publish_action_scope and type(body.kind) == "string"
        and tool_protocol.has_addressed_kind(body.kind, tool_protocol.invoke) and invocation and invocation.conversation_id then
      local seen = {}
      for _, folder in ipairs(instructions.folders_for_tool_call(body.name, body.args, nefor.engine.cwd())) do
        local root = instruction_files.resolve_scope(folder, nil, instruction_cwd)
        if not seen[root] then
          seen[root] = true
          translator.publish(tool_protocol.action_scope_entered {
            root = root,
            invocation = invocation,
          }, nil)
        end
      end
    end

    -- Default (hello included): republish verbatim.
    translator.publish(env.body, nil)
  end

  local function from_plugin(envs)
    for _, env in ipairs(envs) do
      handle_inbound(env)
    end
  end

  -- to_plugin: AGENTS.md hook before forwarding; skip replay +
  -- self-emissions; framework-only fields (e.g. `replay`) stripped
  -- before json-encoding because the protocol parser rejects them.
  local function to_plugin(envs)
    for _, env in ipairs(envs) do
      if not env.replay and env.from ~= gate_name then
        if type(env.body) == "table" and env.body.kind == graph_protocol.run_started.kind then
          run_bindings.bind(env.body, env.from)
        end
        if type(env.body) == "table"
            and env.body.kind == translator.kinds.tool_advertise then
          gate_lib.record_tool_contexts_from_advertise(instructions, env.body)
        end
        local invocation = type(env.body) == "table" and env.body.invocation or nil
        if env.from ~= "mag" or (type(invocation) == "table" and (
            invocation.actor_id ~= env.body.from
            or invocation.capability_id ~= env.body.id
            or not run_bindings.validate(invocation))) then
          invocation = nil
        end
        local emitter = chat_emitter.instruction(
          invocation,
          function(body) envelope.emit(nil, body) end
        )
        if not emitter.valid() and type(env.body) == "table"
            and env.body.kind == translator.kinds.tool_invoke then
          nefor.log.warn("tool-gate: instruction notice suppressed for invalid scope", {
            tool = env.body.name,
            reason = emitter.validation_error(),
          })
        end
        gate_lib.agents_md_emit_for_invoke(instructions, translator, env, emitter, instruction_cwd)
        nefor.engine.deliver(gate_name, json.encode({
          type = env.type,
          from = env.from,
          ts   = env.ts,
          body = env.body,
        }))
      end
    end
  end

  return {
    name        = gate_name,
    command     = command,
    from_plugin = from_plugin,
    to_plugin   = to_plugin,
    to_plugin_readonly = true,
    receive_msg = function(_) end,
  }
end

-- A capability provider binary wrapped as a tool source.
--
-- `tools(capability)` returns `libs.tool` definitions; `capability.invoke(call,
-- name, args)` delivers `<name>.capability.invoke { id, capability, args }` to
-- the binary and `capability.cancel(call)` delivers `<name>.capability.cancel
-- { id }`. The binary answers `capability.result { id, output | error }` and
-- may report `capability.stream { id, stream, text }`; both settle or update
-- the pending call, which emits `tool.result` / `tool.stream` as this actor.
--
-- to_plugin only runs once the binary is ready, so advertising on
-- `<gate>.hello` there implies the capabilities can be served.
function M.capability_tools_spec(opts)
  if type(opts) ~= "table" then error("tools.capability_tools_spec: options must be a table", 2) end
  local on_capability_lost = opts.on_capability_lost
  if type(on_capability_lost) ~= "function" then
    return nil, settings.invalid("tools.capability_tools_spec: on_capability_lost must be a function")
  end
  local name, command, gate = opts.name, opts.command, opts.gate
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

  local pending = {}
  local function deliver(body)
    nefor.engine.deliver(name, json.encode({
      type = "event", from = name, ts = nefor.engine.now(), body = body,
    }))
  end
  local invoke_capability = tool_protocol.addressed(name, tool_protocol.capability_invoke)
  local cancel_capability = tool_protocol.addressed(name, tool_protocol.capability_cancel)
  local capability = {}
  function capability.invoke(call, capability_name, args)
    pending[call.id] = call
    local encoded, payload = pcall(json.encode, { type = "event", from = name,
      ts = nefor.engine.now(), body = invoke_capability {
        id = call.id, capability = capability_name, args = args } })
    local admitted, fault
    if encoded then admitted, fault = pcall(nefor.engine.deliver, name, payload) end
    if admitted then return end
    pending[call.id] = nil
    if encoded and not (nefor.engine.error_kind and nefor.engine.error_kind(fault)) then error(fault, 0) end
    call.err("Capability invocation publication failed; prior effects are unknown")
  end
  function capability.cancel(call)
    local admitted, fault = pcall(deliver, cancel_capability { id = call.id })
    if not admitted then
      if not (nefor.engine.error_kind and nefor.engine.error_kind(fault)) then error(fault, 0) end
      -- A rejected cancel cannot prove that the native operation stopped.
      -- Reconcile through request authority before releasing its waiter.
      on_capability_lost(name,
        "Capability cancellation publication failed; accepted outcomes are unknown")
    end
    pending[call.id] = nil
  end

  local source
  local function publish(body)
    local admitted = envelope.checked_emit_as(name, nil, body)
    if admitted then return end
    local call = pending[body.id]
    if call and body.kind == tool_protocol.stream.kind then capability.cancel(call) end
    pending[body.id] = nil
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

  local function from_plugin(envs)
    for _, env in ipairs(envs) do
      local body = env.body
      if type(body) == "table" and body.kind == tool_protocol.capability_result.kind then
        local call = pending[body.id]
        pending[body.id] = nil
        if call then
          if tool_protocol.has_error(body) then call.err(body.error) else call.ok(body.output) end
        end
      elseif type(body) == "table" and body.kind == tool_protocol.capability_stream.kind then
        local call = pending[body.id]
        if call then call.stream(body.stream, body.text, { skipped_bytes = body.skipped_bytes }) end
      elseif type(body) == "table" then
        nefor.engine.send(json.encode({
          type = "event", from = env.from or name, ts = nefor.engine.now(), body = body,
        }))
      end
    end
  end

  local function to_plugin(envs)
    for _, env in ipairs(envs) do
      local body = env.body
      if not env.replay and env.from ~= name and type(body) == "table" then
        if body.kind == gate .. ".hello" then
          source.advertise(gate)
        else
          source.receive(body)
        end
      end
    end
  end

  return {
    name        = name,
    command     = command,
    source      = source,
    from_plugin = from_plugin,
    to_plugin   = to_plugin,
    to_plugin_readonly = true,
    receive_msg = function(_) end,
  }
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
  return M.capability_tools_spec {
    name = "basic-tools",
    command = {
      binary,
      "--read-file-max-bytes", tostring(max_read_bytes),
    },
    gate = gate,
    on_capability_lost = options.on_capability_lost,
    tools = function(capability)
      return require("libs.basic-tools").tools {
        max_read_bytes = max_read_bytes,
        invoke = capability.invoke,
        cancel = capability.cancel,
        classify_command = options.classify_command,
        classify_argv = options.classify_argv,
        decide_write = options.decide_write,
      }
    end,
  }
end

function M.git_worktree_actor_spec(options)
  options = options or {}
  local binary, binary_err = required_string(options.binary, "tools.git_worktree_actor_spec binary")
  if binary_err then return nil, binary_err end
  local gate, gate_err = required_string(options.gate, "tools.git_worktree_actor_spec gate")
  if gate_err then return nil, gate_err end
  return M.capability_tools_spec {
    name = "git-worktree",
    command = { binary },
    gate = gate,
    on_capability_lost = options.on_capability_lost,
    tools = function(capability)
      return require("libs.git-worktree").tools {
        invoke = capability.invoke,
        decide_create = options.decide_create,
        decide_open = options.decide_open,
      }
    end,
  }
end

return M
