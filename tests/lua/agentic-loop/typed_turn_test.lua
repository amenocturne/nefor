local draft = require("nodes.turn.draft")
local tools = require("nodes.turn.tools")
local offer = assert(tools.offer({ "read" }, { read = true }, true, true))
tools.add_result_tools(offer, { type = "array" })
assert(table.concat(offer.names, ",") == "read,write_output,submit_output,self_compact")
assert(not tools.offer({ "submit_output" }, {}, false, true))

local files = {}
local function save(path, text)
  files[path] = text
  return true
end
nefor.fs = {
  data_root = function() return "data" end,
  read = function(path) return files[path], "missing" end,
  mkdir_p = function() return true end,
  write_file = save, create_file = save,
}
function os.rename(from, to)
  files[to], files[from] = files[from], nil
  return true
end
local function check(text, reply)
  if text == "[]" then return reply { ok = true, value = nefor.json.mark_array({}) } end
  reply { ok = false, error = { kind = "invalid_json", message = "bad" } }
end
local run = draft.new(true, check)
local submit = { name = "submit_output", id = "s", args = {} }
local function write(text, old)
  return { name = "write_output", id = "w", args = { new_string = text, old_string = old, validate = true } }
end
local function once(call)
  local result
  run({ call }, function(_, slots, answer)
    assert(not answer)
    result = slots[1].output
  end)
  return assert(result)
end
assert(once(submit).validation.error.code == "draft_read_failed")
local invalid = once(write("aaa"))
assert(invalid.validation.saved and invalid.validation.status == "invalid")
assert(once(write("b", "aa")).error.code == "non_unique_match")
assert(once(write("b", "z")).error.code == "missing_match")
assert(files[invalid.draft] == "aaa")
run({ write("[]", "aaa"), { name = "read", id = "r" }, submit }, function(external, slots, answer)
  assert(not answer and #external == 1 and external[1].id == "r")
  assert(slots[1].output.validation.status == "valid" and files[slots[1].output_path])
  assert(slots[3].output.validation.error.code == "standalone_submission_required")
end)
local accepted = {}
run({ submit }, function(_, slots, answer)
  accepted.answer = answer
  assert(slots[1].output.submission == "accepted")
end)
assert(nefor.json.encode(accepted.answer.value.collection.items) == "[]")

local conv = require("nefor.conversation_protocol")
local provider = require("nefor.provider_protocol")
local params = { schema = { version = 2, root = { kind = "list", item = { kind = "string" } } },
  draft_collection = true, model_profile = { present = false }, reasoning_effort = { present = false },
  provider = "mock", model = "test", tools = {}, compaction_policy = { constructor = "Disabled", value = nefor.json.decode("null") },
  tool_approval_policy = { constructor = "Default" } }

-- A turn with these answers of the model. Returns how it ended, and how often MAG was
-- asked about the type.
local function play(answers)
  local queue, requests, checks, ended = {}, 0, 0, nil
  local model = require("nodes.model_turn").new(function(body) queue[#queue + 1] = body end, {},
    require("libs.model-context").new { result_bytes = 32 * 1024, round_bytes = 96 * 1024 }, 2)
  local function fire(id, constructor, value)
    model { kind = "mag.model_turn", run_id = "run", node_id = "test", firing_id = id, context = { scope = "scope" },
      params = params, input = { constructor = constructor, value = value } }
  end
  fire("start", "Left", "give a list")
  for sequence = 1, 200 do
    local body = table.remove(queue, 1)
    if not body then break end
    if body.kind == conv.fact_append.kind then
      body.fact.sequence = sequence
      model(conv.fact_recorded { event = body.fact })
    elseif body.kind == "mag.schema" then
      checks = checks + 1
      local reply = { kind = "mag.schema_result", id = body.id }
      if body.source then check(body.source, function(value) reply.validation = value end)
      else reply.json_schema = { type = "array" } end
      model(reply)
      model(reply)
    elseif body.kind == conv.compaction_prepare_request.kind then
      model(conv.compaction_prepared { request_id = body.request_id, outcome = { kind = "Ready" } })
    elseif body.kind == conv.context_request.kind then
      model(conv.context_snapshot { request_id = body.request_id, context = { watermark = sequence, policy_state = {} } })
    elseif body.kind == provider.invoke_requested.kind then
      requests = requests + 1
      assert(#body.tool_specs == 2)
      model(provider.event { conversation_id = body.conversation_id, request_id = body.request_id,
        event = "completed", result = assert(answers[requests]) })
    elseif body.kind == "graph.node.done" then
      local output = assert(body.output, body.error).value
      if output.constructor == "ToolCalls" then
        assert(#output.value.calls == 0)
        fire("resume", "Right", { feedback = { results = {} }, following = {} })
      else
        assert(not ended and output.constructor == "Finished")
        ended = output.value
      end
    end
  end
  assert(requests == #answers)
  return assert(ended), checks
end

local answer, checks = play { { text = "not yet" }, { tool_calls = { write("[]") } }, { tool_calls = { submit } } }
assert(answer.constructor == "Ok" and #answer.value.collection.items == 0 and checks == 3)

-- Arguments that can't be read end the turn when that happens too often in a row.
local unreadable = { tool_calls = { { name = "write_output", id = "w", arguments = '{"new_string": ' } } }
answer = play { unreadable, { tool_calls = { write("[]") } }, unreadable, unreadable }
assert(answer.constructor == "Error")
assert(answer.value.reason.value.message:find("2 times in a row", 1, true))

-- A response that hands the answer in and compacts does neither.
local compact = { name = "self_compact", id = "c", args = {} }
answer, checks = play { { tool_calls = { write("[]") } }, { tool_calls = { submit, compact } }, { tool_calls = { submit } } }
assert(answer.constructor == "Ok" and checks == 3)
