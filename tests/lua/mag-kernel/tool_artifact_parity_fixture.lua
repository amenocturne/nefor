local kernel = assert(package.searchpath("kinds", package.path)):match("^(.*)/")
local root = kernel .. "/../../../.."
local run_tool = require("factories.run-tool")
local prepare = require("factories.tool-result").prepare_raw
local protocol = require("nefor.conversation_protocol")
local runtime = require("libs.conversation-manager.runtime")
local json = nefor.json
local model_context = require("libs.model-context")

return function(continuation_request, batch)
  local function quote(s) return "'" .. s:gsub("'", "'\\''") .. "'" end
  local function command(cmd)
    local pipe = assert(io.popen(cmd))
    local out = assert(pipe:read("*a"))
    assert(pipe:close())
    return out
  end
  local tmp = command("mktemp -d " .. quote((os.getenv("TMPDIR") or "/tmp") .. "/nefor-artifact.XXXXXX")):gsub("\n$", "")
  local saved_fs, saved_engine, saved_path, saved_log = nefor.fs, nefor.engine, package.path, nefor.log
  local open = io.open
  local function exercise()
    local probes = {}
    nefor.fs = {
      data_root = function() return tmp end,
      mkdir_p = function(path) return { ok = os.execute("mkdir -p " .. quote(path)) } end,
      exists = function(path)
        probes[#probes + 1] = path
        return os.execute("test -e " .. quote(path)) == true
      end,
      temp_dir = function(parent)
        return (command("mktemp -d " .. quote(parent .. "/.tmp-XXXXXX")):gsub("\n$", ""))
      end,
    }
    nefor.engine = { now = function() return "fixture" end }
    nefor.log = { info = function() end }
    package.path = root .. "/plugins/tool-gate/lua/?/init.lua;" .. root .. "/plugins/tool-gate/lua/?.lua;" .. package.path
    local input = batch[1]
    local advertised, path = require("tool-gate").maybe_dump_output({ kind = "tool.result", id = input.id,
      name = input.name, output = input.output }, "artifact-parity")
    assert(path and advertised.full_tool_output_path == path and #advertised.output < #input.output)
    local dump = assert(io.open(path, "rb"))
    assert(dump:read("*a") == input.output)
    assert(dump:close())

    local store = require("work-run").result_store()
    local invocation, slot
    local runner = assert(run_tool.construct("parity.run-tool", {
      tools = { input.name }, tool_approval_policy = { constructor = "Default" },
    }, function(msg)
      if msg.kind == "capability.invoke" then invocation = msg end
      if msg.kind == "generic-tool.ToolHandle" then slot = store.take_results(msg.value)[1] end
    end, store))
    runner.deliver { firing_id = "artifact-slot", messages = { { tag = "generic-tool.ToolCalls",
      message = { value = { calls = { { id = input.id, name = input.name, args = {} } } } },
    } } }
    runner.deliver { kind = "reply", ref = assert(invocation).ref, result = advertised.output,
      output_path = advertised.output_path, full_tool_output_path = advertised.full_tool_output_path }
    assert(slot.full_tool_output_path == path and assert(prepare(slot)).full_tool_output_path == path)
    assert(assert(prepare { id = input.id, name = input.name, output = "x", full_tool_output_path = "" })
      .full_tool_output_path == nil)

    local results = { slot, batch[2], batch[3], batch[4], batch[5] }
    -- A second successful tool has convincing path-like text but never advertised a file.
    results[3] = { id = batch[3].id, name = batch[3].name, output = advertised.output, output_path = path }
    assert(#results[1].output + #results[3].output + model_context.ITEM_LIMIT * 2 + #results[4].output
      > model_context.TURN_LIMIT)
    local messages, facts, _, retained, conversation_id, _, send, replies = continuation_request(results, "artifact")
    local prefix = table.concat(retained, "\n")
    local expected = messages[3].content
    local count = 0
    for _, fact in ipairs(facts) do
      if fact.full_tool_output_path then
        assert(fact.kind == "tool_result_recorded" and fact.full_tool_output_path == path)
        count = count + 1
      end
    end
    assert(count == 1 and #probes == 0)

    local function request(id, call)
      return protocol.tool_result_request { request_id = id, conversation_id = conversation_id, tool_call_id = call }
    end
    local function lookup(id, call, text, unavailable)
      send(request(id, call))
      local reply = assert(table.remove(replies, 1))
      assert(reply.request_id == id and reply.conversation_id == conversation_id and reply.tool_call_id == call)
      assert(reply.text == text and reply.error == nil and reply.full_tool_output_unavailable == unavailable)
    end
    io.open = function() error("model-facing lookup must not open the artifact") end
    lookup("present", slot.id, expected)
    assert(#probes == 1 and probes[1] == path)
    assert(os.remove(path))
    lookup("absent", slot.id, expected, true)
    lookup("lookalike", results[3].id, messages[5].content)
    assert(#probes == 2 and probes[2] == path)

    local plain = { id = slot.id, name = slot.name, output = slot.output, output_path = slot.output_path }
    results[1] = plain
    local without_metadata = continuation_request(results, "no-artifact")
    for i, message in ipairs(messages) do
      assert(message.content == without_metadata[i].content and message.tool_call_id == without_metadata[i].tool_call_id)
    end

    local cold = runtime.build { read_imported = true, resume_id = "cold", now = function() return "cold" end,
      emit = function() error("historical lookup or fact produced a live effect") end }
    for _, payload in ipairs(retained) do cold.receive_msg { origin = "conversation-manager", payload = payload, historical = true } end
    cold.receive_msg { origin = "chat", historical = true, payload = json.encode({ type = "event", from = "chat",
      body = request("historical", slot.id) }) }
    local restored = assert(cold._internals.reader():context(conversation_id, { provider = "parity", model = "offline" }))
    for i = 3, #messages do
      assert(restored.messages[i].content == messages[i].content
        and restored.messages[i].tool_call_id == messages[i].tool_call_id)
    end
    assert(#probes == 2 and table.concat(retained, "\n") == prefix)
  end
  local ok, err = pcall(exercise)
  io.open = open
  nefor.fs, nefor.engine, package.path, nefor.log = saved_fs, saved_engine, saved_path, saved_log
  assert(os.execute("rm -rf " .. quote(tmp)))
  assert(ok, err)
end
