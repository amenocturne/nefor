local root = _repo_root
local runtime = require("libs.conversation-manager.runtime")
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
    nefor.fs = {
      data_root = function() return tmp end,
      mkdir_p = function(path) return { ok = os.execute("mkdir -p " .. quote(path)) } end,
      temp_dir = function(parent)
        return (command("mktemp -d " .. quote(parent .. "/.tmp-XXXXXX")):gsub("\n$", ""))
      end,
    }
    nefor.engine = { now = function() return "fixture" end }
    nefor.log = { info = function() end, warn = function() end }
    package.path = root .. "/plugins/tool-gate/lua/?/init.lua;" .. root .. "/plugins/tool-gate/lua/?.lua;" .. package.path
    local input = batch[1]
    local advertised, path = require("tool-gate").maybe_dump_output({ kind = "tool.result", id = input.id,
      name = input.name, output = input.output }, "artifact-parity")
    assert(path and advertised.full_tool_output_path == path and #advertised.output < #input.output)
    local dump = assert(io.open(path, "rb"))
    assert(dump:read("*a") == input.output)
    assert(dump:close())

    local slot = { id = input.id, name = input.name, output = advertised.output,
      output_path = advertised.output_path, full_tool_output_path = advertised.full_tool_output_path }
    local results = { slot, batch[2], batch[3], batch[4], batch[5] }
    -- A second successful tool has convincing path-like text but never advertised a file.
    results[3] = { id = batch[3].id, name = batch[3].name, output = advertised.output, output_path = path }
    assert(#results[1].output + #results[3].output + model_context.ITEM_LIMIT * 2 + #results[4].output
      > model_context.TURN_LIMIT)
    local messages, facts, _, retained, conversation_id = continuation_request(results, "artifact")
    local count = 0
    for _, fact in ipairs(facts) do
      if fact.full_tool_output_path then
        assert(fact.kind == "tool_result_recorded" and fact.full_tool_output_path == path)
        count = count + 1
      end
    end
    assert(count == 1)
    io.open = function() error("the saved text of a tool doesn't come from the file with its whole output") end
    assert(os.remove(path))

    local plain = { id = slot.id, name = slot.name, output = slot.output, output_path = slot.output_path }
    results[1] = plain
    local without_metadata = continuation_request(results, "no-artifact")
    for i, message in ipairs(messages) do
      assert(message.content == without_metadata[i].content and message.tool_call_id == without_metadata[i].tool_call_id)
    end

    local cold = runtime.build { now = function() return "cold" end,
      emit = function() error("a saved fact was sent again") end }
    local rows = {}
    for i, payload in ipairs(retained) do
      rows[i] = { origin = "step", payload = payload }
    end
    cold.read_old(rows, #rows)
    local restored = assert(cold._internals.reader():context(conversation_id, { provider = "parity", model = "offline" }))
    for i = 3, #messages do
      assert(restored.messages[i].content == messages[i].content
        and restored.messages[i].tool_call_id == messages[i].tool_call_id)
    end
  end
  local ok, err = pcall(exercise)
  io.open = open
  nefor.fs, nefor.engine, package.path, nefor.log = saved_fs, saved_engine, saved_path, saved_log
  assert(os.execute("rm -rf " .. quote(tmp)))
  assert(ok, err)
end
