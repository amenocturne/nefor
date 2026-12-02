local node_approval = require("node-approval")
local kinds = require("kinds")
local action_protocol = require("nefor.action_protocol")
local action_invoke = require("nefor.tool_protocol").capability_invoke

local M = {}

local RESULT_WIRE = "nefor.process.Result"
local FAILURE_WIRE = "nefor.process.CapabilityFailed"
local INPUTS = { "nefor.process.Input" }

local RESULT_TYPE = { kind="named", name="nefor.contracts.ProcessResult", arguments={} }
local FAILURE_TYPE = { kind="named", name="nefor.wire.ProcessFailure", arguments={} }
local INPUT_TYPE = {kind="primitive",name="Unit"}

local function timeout_ms(timeout, actor)
  if type(timeout) ~= "table" or type(timeout.present) ~= "boolean"
      or math.type(timeout.milliseconds) ~= "integer" then
    return nil, actor .. " params.timeout must be a normalized runtime timeout"
  end
  if timeout.present then
    if timeout.milliseconds < 1 then
      return nil, actor .. " normalized runtime timeout must contain positive signed i64 milliseconds"
    end
    return timeout.milliseconds
  end
  if timeout.milliseconds ~= 0 then
    return nil, actor .. " normalized runtime timeout must use milliseconds 0 when absent"
  end
  return nil
end

local function validate_common(params, actor)
  if type(params.cwd) ~= "string" or params.cwd == "" then
    return nil, actor .. " requires a non-empty string params.cwd"
  end
  local _, err = timeout_ms(params.timeout, actor)
  if err then return nil, err end
  return { timeout = params.timeout }
end

local function validate_exec(params)
  local common, err = validate_common(params, "process-exec actor")
  if err then return nil, err end
  if type(params.argv) ~= "table" or #params.argv == 0 then
    return nil, "process-exec actor requires a non-empty list params.argv"
  end
  for index, argument in ipairs(params.argv) do
    if type(argument) ~= "string" then
      return nil, string.format("process-exec actor params.argv[%d] must be a string", index)
    end
  end
  return {
    request = { argv = params.argv, cwd = params.cwd, timeout = common.timeout },
  }
end

local function validate_script(params)
  local common, err = validate_common(params, "shell-script actor")
  if err then return nil, err end
  if type(params.script) ~= "string" or params.script == "" then
    return nil, "shell-script actor requires a non-empty string params.script"
  end
  return {
    request = { script = params.script, cwd = params.cwd, timeout = common.timeout },
  }
end

local function declaration(name, identity, params_type, approval)
  return {
    name = name,
    approval = approval,
    semantic = {
      input = INPUT_TYPE,
      output = RESULT_TYPE,
      inputs = {
        {wire="nefor.process.Input",type=INPUT_TYPE},
      },
      outputs = {
        {wire=RESULT_WIRE,type=RESULT_TYPE},
        {wire=FAILURE_WIRE,type=FAILURE_TYPE,required=false},
      },
    },
    params = params_type,
    template = { relocations = {} },
    inputs = { input = INPUTS },
    outputs = { RESULT_WIRE, FAILURE_WIRE },
    signals = { "kill" },
    identity = identity,
  }
end

local function factory(config)
  local factory_module = {
    declaration = declaration(config.name, config.identity, config.params, config.approval),
  }

  function factory_module.construct(id, params, emit, deps)
    params = params or {}
    local config_args, validation_error = config.validate(params)
    if validation_error then return nil, validation_error end

    local function sign(message)
      message.from = id
      return message
    end

    local pending = {}
    local seq = 0
    local instance = { id = id }

    local function handle_reply(activation)
      local ref = activation.ref or {}
      if not pending[ref.call] then return nil end
      pending[ref.call] = nil

      if activation.error ~= nil then
        return {
          status = "failed",
          failure = FAILURE_WIRE,
          value = { operation = config.capability, error = tostring(activation.error) },
        }
      end
      local result = activation.result
      local termination = type(result) == "table" and result.termination or nil
      local termination_kind = type(termination) == "table" and termination.kind or nil
      local termination_value
      if termination_kind == "code" then
        termination_value = termination.code
      elseif termination_kind == "signal" then
        termination_value = termination.signal
      end
      if type(result) ~= "table"
          or type(result.stdout) ~= "string"
          or type(result.stderr) ~= "string"
          or (termination_kind ~= "code" and termination_kind ~= "signal")
          or type(termination_value) ~= "number"
          or termination_value % 1 ~= 0 then
        return {
          status = "failed",
          failure = FAILURE_WIRE,
          value = {
            operation = config.capability,
            error = "capability returned malformed ProcessResult",
          },
        }
      end

      if deps and type(deps.diagnostic) == "function" then
        deps.diagnostic({ kind = "process_exit", [termination_kind] = termination_value })
      end
      local typed_termination
      if termination_kind == "code" then
        typed_termination = { constructor = "ProcessExited", value = { code = termination_value } }
      else
        typed_termination = { constructor = "ProcessSignaled", value = { signal = termination_value } }
      end
      emit(sign({ kind = RESULT_WIRE, value = {
        stdout = result.stdout, stderr = result.stderr,
        termination = typed_termination,
      }}))
      return { status = "ok" }
    end

    local function handle_input(one)
      local request_args = {}
      for key, value in pairs(config_args.request) do request_args[key] = value end
      seq = seq + 1
      pending[seq] = true
      emit(sign(action_invoke {
        class = action_protocol.class,
        capability = config.capability,
        request = request_args,
        ref = { call = seq },
      }))
      return { status = "pending" }
    end

    function instance.deliver(activation)
      activation = activation or {}
      if activation.kind == "reply" then return handle_reply(activation) end
      return handle_input((activation.messages or {})[1] or {})
    end

    function instance.handle_kill()
      pending = {}
    end

    emit(sign({ kind = kinds.ready }))
    return instance
  end

  return factory_module
end

M.exec = factory({
  name = "process-exec",
  identity = "nefor.factory.process-exec",
  params = { argv = "string[]", cwd = "string", timeout = "record" },
  capability = "process.exec",
  -- Means what the `process.exec` tool says its argument vector means. A
  -- vector bound at run time cannot be classified before the run; the working
  -- directory and the timeout are no part of what is classified.
  approval = {
    noun = "process",
    permission = node_approval.noop(),
    judge = {
      kind = "capability", tool = "process.exec", arguments = { "argv" }, shown = "argv",
      runtime_bound = {
          argv = { "unsure", "its command is bound to a value known only at run time" },
          cwd = "ignored", timeout = "ignored",
      },
    },
    cancel = node_approval.noop(),
  },
  validate = validate_exec,
})

M.script = factory({
  name = "shell-script",
  identity = "nefor.factory.shell-script",
  params = { script = "string", cwd = "string", timeout = "record" },
  capability = "shell.script",
  -- Means what the `shell.script` tool says its script means. A script bound
  -- at run time cannot be classified before the run; the working directory
  -- and the timeout are no part of what is classified.
  approval = {
    noun = "shell script",
    permission = node_approval.noop(),
    judge = {
      kind = "capability", tool = "shell.script", arguments = { "script" }, shown = "script",
      runtime_bound = {
          script = { "unsure", "its command is bound to a value known only at run time" },
          cwd = "ignored", timeout = "ignored",
      },
    },
    cancel = node_approval.noop(),
  },
  validate = validate_script,
})

return M
