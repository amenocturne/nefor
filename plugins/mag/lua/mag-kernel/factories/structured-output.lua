-- Typed JSON provider boundary. Generic provider lifecycle is shared with the
-- prose llm factory; this module owns only schema instruction, validation and
-- editable drafts and explicit submission.
local boundary = require("factories.provider-boundary")
local node_approval = require("node-approval")
local M = {}
local RESULT = "nefor.agent.Result"

M.declaration = {
  name = "structured-output",
  -- Calls the model. What the agent may do is its tool calls, which its
  -- run-tool actor makes under the agent's policy and the gate decides.
  approval = node_approval.inert("model"),
  type_variables = { "T", "R" },
  semantic = {
    input={kind="named",name="nefor.contracts.ProviderInput",arguments={}},
    output={kind="variable",name="R"},
    inputs = {{ wire="generic-provider.ProviderOut", type={kind="named",
      name="nefor.contracts.ProviderInput",arguments={}} }},
    outputs = {
      {wire="generic-tool.ToolCalls",type={kind="named",name="nefor.wire.ToolCalls",arguments={}}},
      {wire=RESULT,type={kind="variable",name="R"}},
    },
  },
  params = {
    model = "string", provider = "string",
    reasoning_effort = "string?",
    provider_options = "table?", compaction_policy = "table",
    tool_approval_policy = "table", -- the agent's policy; selects per-policy tool descriptions
    system = "string?", tools = "table?", history = "table?", schema = "table",
    output_type = "string", error_type = "string",
    provider_error_type = "string",
    conversation_id = "string?",
    initial_messages = "table?", delivery_id = "string?", turn_id = "string?", submission_ids = "table?", input_cause = "string?",
    authored_prompt = "string?",
    dynamic = "bool?", draft_collection = "bool?", dynamic_item_type = "string?", dynamic_item_descriptor = "table?",
  },
  template = { relocations = {}, parameter_equals = { dynamic = false } },
  inputs = { provider_input = "generic-provider.ProviderOut" },
  outputs = { "generic-tool.ToolCalls", RESULT },
  signals = { "kill" },
}

local function json_encode(value)
  return nefor.json.encode(value) or "<unencodable>"
end

local DIAGNOSTIC_LIMIT = 512

local function bounded(value)
  value = tostring(value or "")
  local cut = utf8.offset(value, DIAGNOSTIC_LIMIT + 1)
  if not cut then return value end
  return value:sub(1, cut - 1) .. "…"
end

local function excerpt(value, position)
  local start = math.max(1, (position or 1) - 80)
  while value:byte(start) and value:byte(start) >= 128 and value:byte(start) < 192 do
    start = start + 1
  end
  local finish = utf8.offset(value, 241, start)
  return value:sub(start, finish and finish - 1 or #value)
end

local function diagnostic(validation)
  if type(validation.error) == "table" then
    return bounded(tostring(validation.error.kind or "invalid") .. " at $: "
      .. tostring(validation.error.message or "invalid structured output"))
  end
  local details = {}
  local violations = validation.violations or {}
  for _, violation in ipairs(violations) do
    details[#details + 1] = string.format("%s [%s]: expected %s, got %s (%s)",
      bounded(violation.path or "$"), bounded(violation.code or "invalid"),
      bounded(violation.expected or "schema match"), bounded(violation.actual or "invalid"),
      bounded(violation.message or "validation failed"))
    if #details >= 4 then break end
  end
  if #violations > #details then
    details[#details + 1] = tostring(#violations - #details) .. " additional violations; see complete structured diagnostics"
  end
  return #details > 0 and table.concat(details, "; ") or "invalid structured output at $"
end

local function option(value)
  if type(value) == "string" then
    return { present = true, value = value }
  end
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

local function construct(id, params, emit, deps, full_turn, prompt_only)
  params = params or {}
  deps = deps or {}
  if type(params.schema) ~= "table" then
    return nil, string.format("structured-output '%s': params.schema is required", tostring(id))
  end
  if type(nefor.typed_json) ~= "table"
      or type(nefor.typed_json.validate) ~= "function"
      or type(nefor.typed_json.schema) ~= "function" then
    return nil, "structured-output requires the MAG typed JSON draft bridge"
  end
  if type(params.output_type) ~= "string" or type(params.error_type) ~= "string"
      or type(params.provider_error_type) ~= "string"
 then
    return nil, string.format(
      "structured-output '%s': compiler result constructor ids are required",
      tostring(id))
  end
  params.dynamic = params.dynamic == true
  if params.dynamic and ((params.dynamic_item_type == nil) ~= (params.dynamic_item_descriptor == nil)) then
    return nil, string.format(
      "structured-output '%s': dynamic item type and descriptor must be supplied together",
      tostring(id))
  end
  if params.dynamic and
      (type(params.dynamic_item_type) ~= "string"
        or type(params.dynamic_item_descriptor) ~= "table") then
    return nil, string.format(
      "structured-output '%s': invalid dynamic item type metadata", tostring(id))
  end
  local draft = nil
  local directory = nil
  local dynamic_sequence = 0
  local last_output = nefor.json.decode("null")
  local output_schema = nefor.typed_json.schema(params.schema)
  local provider_params = {}
  for key, value in pairs(params) do provider_params[key] = value end
  provider_params.schema = nil
  provider_params.tools = {}
  for _, name in ipairs(params.tools or {}) do
    if name == "write_output" or name == "submit_output" then
      return nil, "configured tool conflicts with intrinsic result tool: " .. name
    end
    provider_params.tools[#provider_params.tools + 1] = name
  end
  provider_params.tools[#provider_params.tools + 1] = "write_output"
  provider_params.tools[#provider_params.tools + 1] = "submit_output"
  provider_params.tool_specs = {
    { name = "write_output", owner = "mag-runtime", execution = { kind = "routed" },
      description =
        "Writes your result draft: the JSON value of your result for this assignment. It must match this schema:\n"
        .. json_encode(output_schema) .. "\n\n"
        .. "- new_string only: replaces the whole draft.\n"
        .. "- old_string and new_string: replaces the single exact occurrence of old_string. If it occurs zero or several times, the draft is unchanged and an error is returned.\n\n"
        .. "With validate: true, the saved draft is also checked against the schema and any problems are returned. Validation does not submit anything; an invalid draft stays saved so it can be fixed.",
      parameters = { type = "object", additionalProperties = false, required = { "new_string" },
        properties = {
          new_string = { type = "string", description = "Whole draft contents when old_string is absent, or literal replacement text for its unique match." },
          old_string = { type = "string", description = "Optional literal substring to replace. It must occur exactly once in the existing draft; zero or multiple matches fail without changing it." },
          validate = { type = "boolean", default = false, description = "Also check the saved draft against the schema. Defaults to false." },
        } } },
    { name = "submit_output", owner = "mag-runtime", execution = { kind = "routed" },
      description =
        "Submits your result draft and finishes the assignment. The draft is checked against the result schema. "
        .. "If it matches, it becomes your result and your work on this assignment ends. If not, nothing is submitted, "
        .. "the problems are returned, and you can fix the draft and submit again.\n\n"
        .. "Takes no arguments. It is accepted only as the only tool call in a response; alongside other calls it is rejected and the other calls still run.",
      parameters = { type = "object", additionalProperties = false, properties = {} } },
  }
  local function receipt(operation, status, extra)
    local result = { draft = draft, operation = operation, write = status,
      validation = { status = "not_requested" } }
    for key, value in pairs(extra or {}) do result[key] = value end
    return result
  end
  local function read_draft_text()
    local text, err = nefor.fs.read(draft)
    if text == nil then return nil, err end
    -- fs.read preserves bytes; validation and literal edits consume draft text.
    local length, invalid_at = utf8.len(text)
    if length == nil then
      return nil, string.format("Draft is not valid UTF-8 at byte %d.", invalid_at)
    end
    return text
  end
  local function validate_draft()
    local text, err = read_draft_text()
    if text == nil then
      return { status = "operational_error", error = { code = "draft_read_failed", operation = "read",
        draft = draft, message = err, action = "Create the draft with write_output, or repair the file operation and try again." } }
    end
    local checked = nefor.typed_json.validate(params.schema, text)
    if checked.ok then return { status = "valid", value = checked.value } end
    return { status = "invalid", error = checked.error, violations = checked.violations,
      message = diagnostic(checked) }
  end
  local function write_draft(args)
    for key in pairs(args) do
      if key ~= "new_string" and key ~= "old_string" and key ~= "validate" then
        return receipt("write", "failed", { error = { code = "invalid_arguments", message = "Unknown parameter: " .. tostring(key) } })
      end
    end
    if type(args.new_string) ~= "string" or (args.old_string ~= nil and type(args.old_string) ~= "string")
        or (args.validate ~= nil and type(args.validate) ~= "boolean") then
      return receipt("write", "failed", { error = { code = "invalid_arguments", message = "new_string must be a string; old_string optional string; validate optional boolean." } })
    end
    local content = args.new_string
    if args.old_string ~= nil then
      local text, err = read_draft_text()
      if text == nil then return receipt("edit", "failed", { error = { code = "draft_read_failed", message = err, operation = "read", draft = draft, action = "Create the draft with write_output before editing it." } }) end
      local first, last = text:find(args.old_string, 1, true)
      if args.old_string == "" or not first or text:find(args.old_string, first + 1, true) then
        return receipt("edit", "failed", { error = { code = first and "non_unique_match" or "missing_match",
          message = "old_string must be nonempty and match exactly once; draft unchanged.",
          excerpt = excerpt(text, first) } })
      end
      content = text:sub(1, first - 1) .. args.new_string .. text:sub(last + 1)
    end
    local created = nefor.fs.mkdir_p(directory)
    if not created.ok then return receipt("write", "failed", { error = {
      code = "draft_directory_failed", operation = "mkdir", draft = draft,
      message = created.error, action = "Repair the draft directory operation and try write_output again." } }) end
    local saved = nefor.fs.write_file_atomic(draft, content)
    if not saved.ok then return receipt("write", "failed", { error = { code = "draft_write_failed", operation = "write", draft = draft, message = saved.error, action = "Restore draft file access and retry write_output." } }) end
    local result = receipt(args.old_string and "edit" or "write", "saved")
    if args.validate == true then
      result.validation = validate_draft()
      result.validation.saved = true
      result.validation.value = nil
    end
    return result
  end
  local function finish_result(state, value)
    local result_value = { constructor = "Ok", value = value }
    state:finish({ kind=RESULT, value=result_value }, {
      result = value,
      value = result_value,
    })
  end
  local function finish_dynamic(state, values)
    dynamic_sequence = dynamic_sequence + 1
    local collection = id .. "@" .. tostring(dynamic_sequence)
    local sequence = deps.next_collection_seq()
    local messages = {}
    for index, item in ipairs(values) do
      local semantic_value = item
      local value = item

      messages[#messages + 1] = {
        kind = RESULT,
        value = { constructor = "Ok", value = value },
        semantic_value = semantic_value,
        collection_seq = sequence,
        dynamic = { kind = "item", collection = collection, index = index - 1 },
      }
    end
    messages[#messages + 1] = {
      kind = RESULT,
      value = { constructor = "Ok", value = nefor.json.decode("null") },
      collection_seq = sequence,
      dynamic = { kind = "complete", collection = collection, count = #values },
    }
    state:finish_many(messages, {
      result = values,
      value = { constructor = "Ok", value = nefor.json.decode("null") },
      dynamic_count = #values,
    })
  end
  local function error_result(reason)
    return { kind=RESULT, value={ constructor="Error", value={
      last_output=last_output, reason={constructor="ProviderError",value=reason},
    } } }
  end
  return boundary.construct(id, provider_params, emit, {
    conversation = deps.conversation,
    compaction = deps.compaction,
    within_firing = deps.within_firing,
    diagnostic = deps.diagnostic,
    name = "structured-output",
    full_turn = full_turn,
    prompt_only = prompt_only,
    prompt_intrinsics = { write_output = true, submit_output = true },
    hold_prompts_on_error = full_turn,
    emit_turn_cancellation = deps.outputs and deps.outputs[boundary.turn_cancelled.wire],
    emit_turn_completion = deps.outputs and deps.outputs[boundary.turn_completed.wire],
    on_turn_start = function(_state)
      last_output = nefor.json.decode("null")
      directory = nefor.fs.data_root() .. "/output-drafts/" .. nefor.opaque_id()
      draft = directory .. "/output.json"
    end,
    on_final = function(state, result)
      last_output = result
      local text = boundary.answer_text(result)
      if text ~= nil or state:is_streaming() then
        state:append({ role = "assistant", content = text or "" })
      end
      if state:is_draining() then state:fail("structured output drained before submission"); return end
      state:append({ role = "system", visibility = "diagnostic", content =
        "Your response ended without submitting the typed output. Continue the same assignment: finish or repair your existing draft with write_output, then call submit_output({}) as the sole tool call in its response. Do not rewrite an existing draft unnecessarily. Validation alone does not finish." })
      state:retry("output_submission_required")
    end,
    on_tool_calls = function(state, result, calls)
      last_output = result
      for _, call in ipairs(calls) do
        if call.name == "write_output" and not state:is_draining() then call.runtime_result = write_draft(call.args) end
        if call.name == "submit_output" then
          local checked
          if #calls ~= 1 then
            checked = { status = "not_requested", error = { code = "standalone_submission_required", message =
              "submit_output must be the sole tool call in its response. No submission occurred; other permitted calls execute normally. Use write_output with validate:true, then submit separately." } }
          elseif next(call.args) ~= nil then
            checked = { status = "not_requested", error = { code = "invalid_arguments", message = "submit_output takes an empty object {}." } }
          else checked = validate_draft() end
          call.runtime_result = { draft = draft, operation = "submit", submission = checked.status == "valid" and "accepted" or "rejected",
            validation = checked }
          if checked.status == "valid" then
            local value = checked.value
            checked.value = nil
            state:record_calls(result, calls)
            state:append({ role = "tool", tool_call_id = call.id, name = call.name,
              content = json_encode(call.runtime_result) })
            if params.draft_collection then
              finish_result(state, { collection = { items = nefor.json.mark_array(value) } })
            elseif params.dynamic then
              finish_dynamic(state, value)
            else
              finish_result(state, value)
            end
            return true
          end
        end
      end
      for _, call in ipairs(calls) do
        if call.runtime_result then
          local path = draft .. ".receipt-" .. nefor.opaque_id() .. ".json"
          local persisted = nefor.fs.write_file_atomic(path, json_encode(call.runtime_result))
          if persisted.ok then call.runtime_output_path = path end
        end
      end
      return false
    end,
    on_error = function(state, detail, outcome)
      local reason = provider_error(detail)
      local finish = outcome == "interrupted" and state.finish_interrupted or state.finish_error
      finish(state, error_result(reason), { error = reason })
    end,
    on_interrupt = full_turn and params.dynamic and function(state, detail)
      local reason = provider_error(detail)
      state:finish_interrupted(error_result(reason), { reason = "provider_interrupted", error = reason })
    end or nil,
  })
end

function M.construct(id, params, emit, deps)
  return construct(id, params, emit, deps, false)
end

local selection = {kind="named", name="nefor.turn.GenerationSelection", arguments={}}
local turn_input = {kind="adt", name="nefor.turn.ModelInput", arguments={}, constructors={
  {name="Begin", payload={kind="named", name="nefor.turn.TurnStart", arguments={}}},
  {name="Cancel", payload={kind="primitive", name="String"}},
  {name="Followup", payload={kind="list", item={kind="named", name="nefor.turn.TurnNudge", arguments={}}}},
  {name="Left", payload={kind="primitive", name="String"}},
  {name="Messages", payload={kind="named", name="nefor.turn.Projection", arguments={}}},
  {name="Options", payload=selection},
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

local function structured_model(name, prompt_only)
  local result = M.declaration.semantic.outputs[2]
  local outputs = prompt_only
    and {result, boundary.turn_completed, boundary.turn_cancelled}
    or {pending_calls, result, boundary.turn_completed, boundary.turn_cancelled, report}
  local wires = {}
  for i, port in ipairs(outputs) do wires[i] = port.wire end
  local input_wire = prompt_only and "nefor.model.Prompt" or "nefor.model.Input"
  return {
    declaration = {
      name = name,
      approval = M.declaration.approval,
      type_variables = M.declaration.type_variables,
      semantic = {
        input = turn_input, output = M.declaration.semantic.output,
        inputs = {{wire=input_wire, type=turn_input}}, outputs = outputs,
      },
      params = M.declaration.params,
      template = M.declaration.template,
      inputs = prompt_only and { prompt = input_wire } or { turn_input = input_wire },
      outputs = wires,
      signals = M.declaration.signals,
    },
    construct = function(id, params, emit, deps) return construct(id, params, emit, deps, true, prompt_only) end,
  }
end

M.full_turn = structured_model("structured-turn", false)
M.prompt_only = structured_model("structured-prompt", true)

return M
