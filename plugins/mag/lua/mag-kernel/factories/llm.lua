-- Direct-text provider boundary. The compiler selects this factory only for
-- the nominal nefor.contracts.TextAnswer codec; structured contracts use the
-- structured-output factory instead.
local boundary = require("factories.provider-boundary")
local node_approval = require("node-approval")
local M = {}
local RESULT = "nefor.agent.Result"

M.declaration = {
  name = "llm",
  -- Calls the model. What the agent may do is its tool calls, which its
  -- run-tool actor makes under the agent's policy and the gate decides.
  approval = node_approval.inert("model"),
  type_variables = { "R" },
  semantic = {
    input={kind="named",name="nefor.contracts.ProviderInput",arguments={}},
    output={kind="variable",name="R"},
    inputs={{wire="generic-provider.ProviderOut",type={kind="named",name="nefor.contracts.ProviderInput",arguments={}}}},
    outputs={
      {wire="generic-tool.ToolCalls",type={kind="named",name="nefor.wire.ToolCalls",arguments={}}},
      {required=false,wire=RESULT,type={kind="variable",name="R"}},
    },
  },
  params = {
    model = "string", system = "string?", tools = "table?",
    reasoning_effort = "string?",
    provider_options = "table?", compaction_policy = "table",
    tool_approval_policy = "table", -- the agent's policy; selects per-policy tool descriptions
    provider = "string", history = "table?",
    output_type = "string", error_type = "string", provider_error_type = "string",
    conversation_id = "string?", root_conversation = "boolean?",
    initial_messages = "table?", delivery_id = "string?", turn_id = "string?", submission_ids = "table?", input_cause = "string?",
    authored_prompt = "string?",
  },
  template = { relocations = {} },
  inputs = { provider_input = "generic-provider.ProviderOut" },
  outputs = { "generic-tool.ToolCalls", RESULT },
  signals = { "kill", "steer" },
}

local function option(value)
  if type(value) == "string" then return { present = true, value = value } end
  return { present = false, value = "" }
end

local function provider_error(detail)
  if type(detail) == "table" then
    local message = detail.message
    if type(message) ~= "string" or message == "" then message = tostring(detail) end
    return { message = message, detail = option(detail.detail) }
  end
  return { message = tostring(detail), detail = option(nil) }
end

local function record_final_message(state, content)
  local message = { role = "assistant", content = content or "" }
  if not state:complete_streamed_message(message) and message.content ~= "" then
    state:append(message)
  end
end

local function construct(id, params, emit, deps, mode)
  params = params or {}
  deps = deps or {}
  if type(params.output_type) ~= "string" or type(params.error_type) ~= "string"
      or type(params.provider_error_type) ~= "string" then
    return nil, string.format("llm '%s': compiler result constructor ids are required", tostring(id))
  end
  return boundary.construct(id, params, emit, {
    conversation = deps.conversation,
    compaction = deps.compaction,
    within_firing = deps.within_firing,
    diagnostic = deps.diagnostic,
    name = "llm",
    steerable = true,
    full_turn = mode ~= "round",
    emit_turn_report = deps.outputs and deps.outputs["nefor.graph.Value"],
    emit_turn_completion = deps.outputs and deps.outputs[boundary.turn_completed.wire],
    emit_turn_cancellation = deps.outputs and deps.outputs[boundary.turn_cancelled.wire],
    prompt_only = mode == "prompt",
    on_steered_final = function(state, result)
      record_final_message(state, boundary.answer_text(result))
    end,
    on_final = function(state, result)
      local content = boundary.answer_text(result) or ""
      record_final_message(state, content)
      local value = { constructor = "Ok", value = content }
      state:finish({ kind = RESULT, value = value, result = result }, {
          result = result, value = value,
        })
    end,
    on_error = function(state, detail, outcome)
      local finish = outcome == "interrupted" and state.finish_interrupted or state.finish_error
      finish(state, { kind = RESULT, value = {
        constructor = "Error", value = {
          last_output = nefor.json.decode("null"), reason = {
            constructor = "ProviderError", value = provider_error(detail),
          },
        },
      }}, { error = detail })
    end,
  })
end

function M.construct(id, params, emit, deps)
  return construct(id, params, emit, deps, "round")
end

local applied = require("factories.options").applied
local turn_input = {kind="adt", name="nefor.turn.ModelInput", arguments={}, constructors={
  {name="Begin", payload={kind="named", name="nefor.turn.TurnStart", arguments={}}},
  {name="Cancel", payload={kind="primitive", name="String"}},
  {name="Followup", payload={kind="list", item={kind="named", name="nefor.turn.TurnNudge", arguments={}}}},
  {name="Left", payload={kind="primitive", name="String"}},
  {name="Options", payload=applied.type},
  {name="Projected", payload={kind="named", name="nefor.contracts.ProviderInput", arguments={}}},
  {name="Right", payload={kind="named", name="nefor.turn.Round", arguments={}}},
  {name="Steer", payload={kind="named", name="nefor.turn.TurnSteer", arguments={}}},
  {name="StopTurn", payload={kind="named", name="nefor.turn.TurnCancel", arguments={}}},
}}
local report = {required=false, wire="nefor.graph.Value", type={kind="product", items={
  {kind="primitive", name="Int"},
  {kind="adt", name="nefor.turn.TurnReport", arguments={{kind="variable", name="R"}}, constructors={
    {name="Cancelled", payload=boundary.turn_cancelled.type},
    {name="Settled", payload={kind="variable", name="R"}},
    {name="Stop", payload={kind="primitive", name="Unit"}},
  }},
}}}
local pending_calls = {wire="nefor.tools.ToolCalls",type={kind="named",name="nefor.tools.ToolCalls",arguments={}}}
M.full_turn = {
  declaration = {
    name = "model-turn",
    approval = M.declaration.approval,
    type_variables = M.declaration.type_variables,
    semantic = {
      input = turn_input, output = M.declaration.semantic.output,
      inputs = {{wire="nefor.model.Input",type=turn_input}},
      outputs = {pending_calls, M.declaration.semantic.outputs[2], applied, boundary.turn_completed, boundary.turn_cancelled, report},
    },
    params = M.declaration.params,
    template = M.declaration.template,
    inputs = { turn_input = "nefor.model.Input" },
    outputs = { pending_calls.wire, RESULT, applied.wire, boundary.turn_completed.wire, boundary.turn_cancelled.wire, report.wire },
    signals = M.declaration.signals,
  },
  construct = function(id, params, emit, deps) return construct(id, params, emit, deps, "tools") end,
}

M.prompt_only = {
  declaration = {
    name = "model-prompt",
    approval = M.declaration.approval,
    type_variables = M.declaration.type_variables,
    semantic = {
      input = turn_input, output = M.declaration.semantic.output,
      inputs = {{wire="nefor.model.Prompt",type=turn_input}},
      outputs = {M.declaration.semantic.outputs[2], applied, boundary.turn_completed, boundary.turn_cancelled},
    },
    params = M.declaration.params,
    template = M.declaration.template,
    inputs = { prompt = "nefor.model.Prompt" },
    outputs = { RESULT, applied.wire, boundary.turn_completed.wire, boundary.turn_cancelled.wire },
    signals = M.declaration.signals,
  },
  construct = function(id, params, emit, deps) return construct(id, params, emit, deps, "prompt") end,
}

return M
