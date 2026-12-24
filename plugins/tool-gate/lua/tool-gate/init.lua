-- Plugin lib for the tool-gate binary. Translation primitives + two
-- side-effect bridges (huge-output dump-to-file, instruction reminders).

local tool_protocol = require("nefor.tool_protocol")
local envelope         = require("core.envelope")
local tool_output_dump = require("libs.tool.output-dump")

local M = {}

-- Build a translator scoped to a particular gate name.
-- `kinds` exposes the canonical kind strings so callers don't re-derive them.
---@param gate_name string
function M.translator(gate_name)
  assert(type(gate_name) == "string" and #gate_name > 0,
    "tool-gate.translator: gate_name required")

  local hello_kind  = gate_name .. ".hello"
  local outbound_invoke_kind = tool_protocol.addressed(gate_name, tool_protocol.invoke).kind

  local t = {
    gate_name = gate_name,
    kinds = {
      hello                  = hello_kind,
      outbound_tool_invoke   = outbound_invoke_kind,
      tool_result            = tool_protocol.result.kind,
      tool_advertise         = tool_protocol.addressed(gate_name, tool_protocol.advertise).kind,
    },
  }

  function t.is_outbound_tool_invoke(env)
    return type(env) == "table"
      and env.type == "event"
      and type(env.body) == "table"
      and env.body.kind == outbound_invoke_kind
  end

  -- Publish under the gate's identity. Thin wrapper so callers don't
  -- import envelope themselves.
  function t.publish(body, target)
    envelope.emit_as(gate_name, target, body)
  end

  return t
end

-- Swap huge tool.result outputs for an on-disk dump + summary string.
-- Process tools stay intact: MAG consumes their
-- structured output before any model-facing projection can summarize it.
-- Below budget or on bodies without a string id: return body unchanged.
-- On dump failure: log warn and forward the original output.
-- Mutates a shallow copy so the caller's envelope isn't aliased.
---@param body table
---@param chat_id string|nil
---@return table rewritten_body
---@return string|nil dump_path
function M.maybe_dump_output(body, chat_id)
  if type(body) ~= "table" or body.kind ~= tool_protocol.result.kind then return body, nil end
  if body.name == "process.exec" or body.name == "shell.script" then
    return body, nil
  end
  if type(body.id) ~= "string" then return body, nil end
  if not tool_output_dump.should_dump(body.output) then
    return body, nil
  end

  local summary, path, dump_err = tool_output_dump.dump(
    chat_id, body.id, body.output,
    { tool = body.name }
  )
  if summary then
    nefor.log.info("tool-gate: dumped huge tool output to file", {
      tool_id = body.id, path = path, bytes = #summary,
    })
    local rewritten = {}
    for k, v in pairs(body) do rewritten[k] = v end
    rewritten.output = summary
    rewritten.output_path = path
    rewritten.full_tool_output_path = path
    rewritten.source_path = body.source_path
    return rewritten, path
  end

  nefor.log.warn("tool-gate: dump failed; forwarding original output", {
    tool_id = body.id, error = dump_err,
  })
  return body, nil
end

-- A failed reminder does not prevent the gated invocation.
---@param instructions table  -- the wrapper's instruction-files instance
---@param translator table
---@param env table
---@param emitter table  -- instruction notice emitter
---@return integer count
function M.agents_md_emit_for_invoke(instructions, translator, env, emitter, cwd)
  if not translator.is_outbound_tool_invoke(env) then return 0 end
  local body = env.body
  local count, err = instructions.emit_reminders_for_tool_call(body.name, body.args, emitter, cwd)
  if err then
    nefor.log.warn("tool-gate: instruction reminder failed", { tool = body.name, error = err.message })
  end
  return count
end

return M
