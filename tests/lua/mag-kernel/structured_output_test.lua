local tool_result = require("factories.tool-result")
-- The intrinsic editor owns one draft per firing; only standalone submission
-- accepts a validated snapshot. All rejected calls remain ordinary receipts.
local factory = require("factories.structured-output")
local Async = dofile(package.searchpath("kinds", package.path):match("^(.*)/") .. "/../../../../tests/lua/mag-kernel/async_compaction_fixture.lua")
local run_tool = require("factories.run-tool")
local utf8_case = ...
local host_fs = nefor.fs
local files, serial, validations = {}, 0, 0
local real_schema = nefor.typed_json and nefor.typed_json.schema
local real_validate = nefor.typed_json and nefor.typed_json.validate
nefor.opaque_id = function() serial = serial + 1; return tostring(serial) end
nefor.fs = {
  data_root = function() return "/runtime-data" end,
  mkdir_p = function() return { ok = true } end,
  read = function(path)
    if files[path] == nil then return nil, "not found" end
    return files[path], nil
  end,
  write_file_atomic = function(path, text)
    if text == "FAIL_IO" then return { ok = false, error = "disk unavailable" } end
    files[path] = text; return { ok = true }
  end,
}
nefor.typed_json = {
  schema = function(bound) return real_schema and real_schema(bound) or { type = "object", properties = { content = { type = "string" } } } end,
  validate = function(schema, text)
    validations = validations + 1
    if real_validate then return real_validate(schema, text) end
    local ok, value = pcall(nefor.json.decode, text)
    if not ok then return { ok = false, error = { code = "invalid_json", message = tostring(value) } } end
    if schema.root.kind == "list" then return { ok = true, value = value } end
    if type(value.content) ~= "string" then return { ok = false, violations = {
      { path = "$.content", code = "missing_field", expected = "string", actual = "missing", message = "required content" } } } end
    return { ok = true, value = value }
  end,
}
local schema = { version = 2, root = { kind = "record", fields = {
  { name = "content", schema = { kind = "string" } },
} } }
local function last(out, kind)
  for i = #out, 1, -1 do if out[i].kind == kind then return out[i] end end
end
local function count(out, kind)
  local n = 0; for _, v in ipairs(out) do if v.kind == kind then n = n + 1 end end; return n
end
local function make(dynamic, bound_schema, synchronous, compaction_fixture)
  local collection_seq = 0
  local function next_collection_seq()
    collection_seq = collection_seq + 1
    return collection_seq
  end
  local current_schema = bound_schema or schema
  local out, facts = {}, {}
  local actor, err
  local transport = compaction_fixture and compaction_fixture.transport or Async.disabled()
  actor, err = factory.construct("typed", {
    tool_approval_policy = { constructor = "Default" },
    compaction_policy = compaction_fixture and { soft_percent = 60, step_percent = 10, hard_percent = 90 }
      or { constructor = "Disabled" },
    provider = "mock", tools = {}, schema = dynamic and { version = 2,
      root = { kind = "list", item = current_schema.root } } or current_schema,
    output_type = "output", error_type = "error", provider_error_type = "provider-error",
    dynamic = dynamic, dynamic_item_type = dynamic and "item" or nil,
    dynamic_item_descriptor = dynamic and {} or nil,
  }, function(v)
    out[#out + 1] = v
    if synchronous and v.kind == "generic-tool.ToolCalls" then
      actor.deliver({messages = {{message = {value = {content = {}}}}}})
    end
  end, { next_collection_seq = next_collection_seq, compaction = transport.facet, conversation = {
    id = "conversation", turn_id = "turn", emit = function(v)
      facts[#facts + 1] = v
      if compaction_fixture then compaction_fixture.record(v) end
    end,
  } })
  assert(actor, err)
  transport.wrap(actor)
  actor.deliver({ messages = {{ message = { messages = {{ role = "user", content = "assignment" }} } }} })
  return actor, out, facts
end
local function reply(actor, out, calls, text)
  actor.deliver({ kind = "reply", ref = last(out, "capability.invoke").ref,
    result = { text = text, tool_calls = calls } })
end
local function call(name, args, id) return { id = id or name, name = name, args = args or {} } end
local function continue(actor, results)
  local prepared = {}
  for i, result in ipairs(results or {}) do prepared[i] = tool_result.prepare(result) end
  actor.deliver({ messages = {{ message = { value = { content = prepared } } }} })
end
local function receipts(actor, facts)
  local first = #facts + 1
  continue(actor)
  local results = {}
  for i = first, #facts do
    local f = facts[i]
    if f.kind == "tool_result_recorded" then
      results[#results + 1] = nefor.json.decode(f.result)
    end
  end
  return results
end
if utf8_case then
  -- Run these cases with the MAG host's real byte reader and String-taking
  -- validator/writer. The file is changed out of band, not via JSON arguments.
  nefor.fs = host_fs
  local actor, out, facts = make()
  reply(actor, out, {call("write_output", {new_string = '{"content":"original"}'})})
  local draft = receipts(actor, facts)[1].draft
  local binary = '{"content":"match' .. string.char(255) .. '"}'
  assert(os.remove(draft))
  assert(nefor.fs.write_file_new(draft, binary).ok)
  assert(nefor.fs.read(draft) == binary)

  local current = last(out, "capability.invoke").ref
  local first = #facts + 1
  local call_id = "invalid-utf8-" .. utf8_case
  if utf8_case == "edit" then
    -- The replacement matches exactly once but would leave the invalid byte.
    reply(actor, out, {call("write_output", {old_string = "match", new_string = "changed"}, call_id)})
  else
    reply(actor, out, {call("submit_output", {}, call_id)})
  end
  local results = receipts(actor, facts)
  assert(#results == 1 and results[1].draft == draft)
  local rejected = results[1]
  local failure
  if utf8_case == "edit" then
    assert(rejected.operation == "edit" and rejected.write == "failed")
    failure = rejected.error
  else
    assert(rejected.operation == "submit" and rejected.submission == "rejected")
    assert(rejected.validation.status == "operational_error")
    failure = rejected.validation.error
  end
  assert(failure.code == "draft_read_failed" and failure.operation == "read")
  assert(failure.message:find("UTF-8", 1, true))
  local correlated = false
  for i = first, #facts do
    local fact = facts[i]
    if fact.kind == "message_started" and fact.role == "tool" and fact.tool_call_id == call_id then
      correlated = true
    end
  end
  assert(correlated and last(out, "capability.invoke").ref ~= current)
  assert(count(out, "nefor.agent.Result") == 0 and nefor.fs.read(draft) == binary)

  reply(actor, out, {call("write_output", {new_string = '{"content":"repaired"}', validate = true})})
  local repaired = receipts(actor, facts)[1]
  assert(repaired.draft == draft and repaired.write == "saved" and repaired.validation.status == "valid")
  reply(actor, out, {call("submit_output")})
  assert(count(out, "nefor.agent.Result") == 1)
  assert(last(out, "nefor.agent.Result").value.value.content == "repaired")
  return
end

local actor, out, facts = make()
local request = last(out, "capability.invoke").request
assert(request.output_schema == nil and #request.tools == 2 and #request.tool_specs == 2)
assert(request.tool_specs[1].parameters.properties.validate.default == false)
assert(request.tool_specs[1].parameters.properties.new_string.description:find("Whole draft", 1, true))
assert(request.tool_specs[2].description:find("only tool call in a response", 1, true))
local described = request.tool_specs[1].description:match("It must match this schema:\n(.-)\n\n")
assert(described and nefor.json.decode(described).type ~= nil, "write_output carries the activation's result schema")
for _, f in ipairs(facts) do
  assert(not (f.kind == "message_started" and f.role == "system"), "typed activation adds no system instruction")
end
-- Malformed native arguments quarantine the entire batch before any draft edit.
local original_request = last(out, "capability.invoke").ref
reply(actor, out, {call("write_output", {new_string = "must not write"}), {id = "bad", name = "submit_output", arguments = "["}})
assert(last(out, "generic-tool.ToolCalls") == nil and validations == 0)
-- Re-delivery of that stop cannot mutate the current firing or add a reminder.
local current_request = last(out, "capability.invoke").ref
local request_count = count(out, "capability.invoke")
actor.deliver({kind = "reply", ref = original_request, result = {text = "duplicate"}})
assert(last(out, "capability.invoke").ref == current_request and count(out, "capability.invoke") == request_count)
local before = validations
reply(actor, out, {call("write_output", {new_string = "{"})})
local calls = receipts(actor, facts)
local receipt = calls[1]
local draft = receipt.draft
assert(receipt.write == "saved" and receipt.validation.status == "not_requested" and validations == before)
assert(files[draft] == "{")
reply(actor, out, {call("write_output", {new_string = "{", validate = true})})
calls = receipts(actor, facts)
assert(calls[1].write == "saved" and calls[1].validation.status == "invalid")
assert(files[draft] == "{" and count(out, "nefor.agent.Result") == 0)
reply(actor, out, {call("write_output", {new_string = '{"content":"kept"}', validate = true})})
calls = receipts(actor, facts)
assert(calls[1].validation.status == "valid" and count(out, "nefor.agent.Result") == 0)
for _, args in ipairs({
  {old_string = "missing", new_string = "replacement", validate = true},
  {old_string = "", new_string = "replacement", validate = true},
  {new_string = "FAIL_IO", validate = true},
}) do
  before = validations
  reply(actor, out, {call("write_output", args)})
  calls = receipts(actor, facts)
  assert(calls[1].write == "failed" and files[draft] == '{"content":"kept"}')
  assert(validations == before)
end
for _, mixed in ipairs({
  {call("write_output", {old_string = "kept", new_string = "updated", validate = true}), call("submit_output"), call("read_file", {path = "ordinary"})},
  {call("submit_output"), call("write_output", {old_string = "updated", new_string = "kept"})},
}) do
  reply(actor, out, mixed)
  local emitted = {}
  local executor = assert(run_tool.construct("executor", {tools = {"read_file"},
    tool_approval_policy = { constructor = "Default" }}, function(v) emitted[#emitted + 1] = v end))
  local tool_calls = last(out, "generic-tool.ToolCalls")
  assert(table.concat(tool_calls.value.request_local_tools, ",") == "write_output,submit_output")
  assert(#tool_calls.value.calls == #mixed - 2)
  local refs = (tool_calls.control_metadata or {}).tool_result_refs
  if #mixed == 3 then
    assert(#refs == 1 and refs[1].index == 1 and refs[1].tool_call_id == "read_file")
    assert(refs[1].conversation_id == "conversation")
  else
    assert(refs == nil, "intrinsic settlements produce no executable tool references")
  end
  executor.deliver({messages = {{tag = "generic-tool.ToolCalls", message = tool_calls}}})
  if #mixed == 3 then
    assert(count(emitted, "capability.invoke") == 1)
    local invoked = last(emitted, "capability.invoke")
    assert(invoked.request.name == "read_file" and table.concat(invoked.request.allowlist, ",") == "read_file")
    assert(table.concat(invoked.request.request_local_tools, ",") == "write_output,submit_output")
    executor.deliver({kind = "reply", ref = invoked.ref, result = "normal result"})
  else assert(count(emitted, "capability.invoke") == 0) end
  local handle = last(emitted, "generic-tool.ToolHandle")
  assert(handle and #handle.results == #mixed - 2)
  local first = #facts + 1
  continue(actor, handle.results)
  local ids, rejected = {}, nil
  for i = first, #facts do
    local f = facts[i]
    if f.kind == "tool_result_recorded" then
      local ok, result = pcall(nefor.json.decode, f.result)
      if ok and result.submission then rejected = result end
    elseif f.kind == "message_started" and f.role == "tool" then
      ids[#ids + 1] = f.tool_call_id
    end
  end
  assert(rejected and rejected.submission == "rejected" and rejected.validation.error.code == "standalone_submission_required")
  for i, c in ipairs(mixed) do assert(ids[i] == c.id, "model's mixed call order is preserved") end
  assert(count(out, "nefor.agent.Result") == 0)
end
reply(actor, out, {call("write_output", {new_string = '{"content":"aaa"}'})})
continue(actor)
before = validations
reply(actor, out, {call("write_output", {old_string = "aa", new_string = "b", validate = true})})
calls = receipts(actor, facts)
assert(calls[1].error.code == "non_unique_match" and files[draft] == '{"content":"aaa"}' and validations == before)
-- Repeated final prose produces one reminder per stop and preserves prose.
for i = 1, 5 do reply(actor, out, nil, "investigation " .. i) end
assert(count(out, "nefor.agent.Result") == 0)
local reminders, investigations = 0, 0
for _, f in ipairs(facts) do
  if f.kind == "content_chunk_appended" then
    local text = f.chunk.data
    if type(text) == "string" and text:find("Your response ended", 1, true) then reminders = reminders + 1 end
    if type(text) == "string" and text:find("investigation", 1, true) then investigations = investigations + 1 end
  end
end
assert(reminders == 5 and investigations == 5)
-- Fresh validation reads the current draft, not a cached previous valid value.
files[draft] = "{}"
reply(actor, out, {call("submit_output")})
calls = receipts(actor, facts)
assert(calls[1].submission == "rejected" and calls[1].validation.status == "invalid" and count(out, "nefor.agent.Result") == 0)
files[draft] = '{"content":"accepted"}'
local requests = count(out, "capability.invoke")
reply(actor, out, {call("submit_output")})
assert(count(out, "capability.invoke") == requests and count(out, "nefor.agent.Result") == 1)
assert(last(out, "nefor.agent.Result").value.value.content == "accepted")
files[draft] = "{}"
assert(last(out, "nefor.agent.Result").value.value.content == "accepted")
-- A later firing has a fresh private draft.
actor.deliver({messages = {{message = {text = "next assignment"}}}})
reply(actor, out, {call("submit_output")})
calls = receipts(actor, facts)
assert(calls[1].draft ~= draft and calls[1].submission == "rejected" and calls[1].validation.status == "operational_error")
assert(calls[1].validation.error.code == "draft_read_failed" and calls[1].validation.error.message == "not found")
-- Dynamic values emit only after complete collection validation.
for _, value in ipairs({'[]', '[{"content":"first"},{"content":"second"}]'}) do
  local dynamic, dynamic_out = make(true)
  reply(dynamic, dynamic_out, {call("write_output", {new_string = value})})
  continue(dynamic)
  reply(dynamic, dynamic_out, {call("submit_output")})
  local outputs = {}; for _, v in ipairs(dynamic_out) do if v.kind == "nefor.agent.Result" then outputs[#outputs + 1] = v end end
  local expected = value == '[]' and 0 or 2
  assert(#outputs == expected + 1 and outputs[#outputs].dynamic.kind == "complete")
  assert(outputs[#outputs].dynamic.count == expected)
  if expected == 2 then assert(outputs[1].value.value.content == "first" and outputs[2].value.value.content == "second") end
end

-- Canonical products/scalars and a value-named record survive submission with
-- no provider-only root envelope. These cases protect the runtime wire codec.
if real_validate then
  for _, candidate in ipairs({
    {root = {kind = "int"}, text = "3"},
    {root = {kind = "product", components = {{kind = "string"}, {kind = "int"}}}, text = '["task",3]'},
    {root = {kind = "named", name = "test.Value", body = {kind = "record", fields = {{name = "value", schema = {kind = "int"}}}}}, text = '{"value":3}'},
  }) do
    local a, o, f = make(false, {version = 2, root = candidate.root})
    reply(a, o, {call("write_output", {new_string = candidate.text, validate = true})})
    local c = receipts(a, f)
    assert(c[1].validation.status == "valid")
    reply(a, o, {call("submit_output")})
    assert(nefor.json.encode(last(o, "nefor.agent.Result").value.value) == candidate.text)
  end
end

-- Drain must settle pending recoverable responses instead of waiting forever
-- for a correction round that lifecycle policy disallows.
for _, pending_calls in ipairs({
  {{id = "bad", name = "write_output", arguments = "["}},
  {call("write_output", {new_string = "{}"})},
  {call("submit_output")},
}) do
  local a, o, f = make()
  a.handle_drain()
  reply(a, o, pending_calls)
  assert(count(o, "mag.failed") == 1 and count(o, "capability.invoke") == 1)
  local terminal = 0
  for _, fact in ipairs(f) do if fact.kind == "turn_failed" then terminal = terminal + 1 end end
  assert(terminal == 1)
end

-- Intrinsic receipts can return synchronously through the graph. Continuation
-- must be latched before emitting calls, so repair uses the same draft/firing.
do
  local a, o, f = make(false, nil, true)
  reply(a, o, {call("write_output", {new_string = "{"})})
  local function last_receipt()
    for i = #f, 1, -1 do
      if f[i].kind == "tool_result_recorded" then return nefor.json.decode(f[i].result) end
    end
  end
  local original_draft = last_receipt().draft
  reply(a, o, {call("write_output", {old_string = "{", new_string = '{"content":"synchronous"}', validate = true})})
  local result = last_receipt()
  assert(result.draft == original_draft and result.write == "saved" and result.validation.status == "valid")
  reply(a, o, {call("submit_output")})
  assert(count(o, "capability.invoke") == 3 and last(o, "nefor.agent.Result").value.value.content == "synchronous")
end

-- Intrinsic self/submit conflicts reject the entire batch before draft edits,
-- validation, ordinary dispatch or dynamic result production.
for _, dynamic in ipairs({ false, true }) do
  local a, o, f = make(dynamic)
  local files_before, validation_before = nefor.json.encode(files), validations
  reply(a, o, {call("self_compact"), call("submit_output"),
    call("write_output", {new_string = '{"content":"must not save"}', validate = true}), call("shell.script")})
  assert(nefor.json.encode(files) == files_before and validations == validation_before)
  assert(count(o, "generic-tool.ToolCalls") == 0 and count(o, "nefor.agent.Result") == 0)
  local errors = 0
  for _, fact in ipairs(f) do
    if fact.kind == "tool_error_recorded" then
      assert(fact.error == "compaction_terminal_conflict"); errors = errors + 1
    end
  end
  assert(errors == 4 and count(o, "capability.invoke") == 2)
end

-- Structured and dynamic final-output repair cannot bypass the common hard gate.
for _, dynamic in ipairs({ false, true }) do
  local view = { context = { history_length = 1 }, watermark = 0, history_id = {"h"},
    policy_state = { epoch_id = "original", notices = {} } }
  local requested
  local fixture = { sync = {
    barrier = function() return { watermark = view.watermark } end,
    prepare = function() return { kind = "Ready", regular_window = 100, capability = { kind = "supported" } } end,
    read = function() return view end,
    request_compaction = function(compaction_request, handle) compaction_request.request_id = handle.id; requested = compaction_request; view.pending_compaction = compaction_request; return { kind = "Accepted" } end,
  }, record = function(fact)
    view.watermark = view.watermark + 1
    if fact.kind == "response_usage_recorded" then view.latest_response_usage = fact.latest_response_usage end
    if fact.kind == "message_completed" then view.context.history_length = view.context.history_length + 1 end
  end }
  fixture.transport = Async.new(fixture.sync)
  local a, o = make(dynamic, nil, nil, fixture)
  a.deliver({ kind = "reply", ref = last(o, "capability.invoke").ref,
    result = { text = "not submitted", usage = { total_tokens = 95 } } })
  assert(requested and requested.trigger == "hard" and count(o, "capability.invoke") == 1)
  view.pending_compaction = nil; view.latest_response_usage = nil
  view.policy_state = { epoch_id = requested.request_id, notices = {} }
  fixture.transport.settle(fixture.transport.pending_compact, { kind = "Ok", value = {
    status = "compacted", request_id = requested.request_id, epoch_id = requested.request_id } })
  fixture.transport.pump("request_compaction")
  assert(count(o, "capability.invoke") == 2)
end
