-- The validator's actor: it forwards the gate's question to the chat surface
-- and decides nothing. Driven by executor/tests/example_tool_validator_test.rs.

local tv = require("libs.tool-validator").build {
  classifier = "/managed/plugins/da/bin/da", classifier_args = require("config.classifier"),
  submit = function() error("a question is not classified") end, command_fastpaths = {},
}
local json = nefor.json

local function assert_eq(actual, expected, msg)
  if actual ~= expected then
    error(string.format("assertion failed: %s\n  expected: %s\n  actual:   %s",
      msg or "values differ", tostring(expected), tostring(actual)), 2)
  end
end

local function decode_calls()
  local out = {}
  for _, c in ipairs(_test.calls()) do
    local decoded = json.decode(c.payload)
    if type(decoded) == "table" and type(decoded.body) == "table" then
      out[#out + 1] = decoded.body
    end
  end
  return out
end

local function feed(validator, body)
  validator.receive_msg({
    ts = "2026-05-08T00:00:00.000Z", origin = "tool-gate",
    payload = json.encode({ type = "event", from = "tool-gate", body = body }),
  })
end

-- A question from the gate becomes one popup request, whatever the tool.
for _, tool in ipairs({ "shell.script", "write_file", "mag-apply", "read_file" }) do
  _test.calls_clear()
  feed(tv, {
    kind = "chat.tool.permission_request", id = "ask-" .. tool, tool = tool,
    args = { script = "forbidden rm" }, approval_policy = "Default",
    reason = "not shown to be safe", allowlist = { tool },
  })
  local calls = decode_calls()
  assert_eq(#calls, 1, tool .. ": exactly one envelope")
  assert_eq(calls[1].kind, "chat.tool.popup_request", tool .. ": the question is shown, not answered")
  assert_eq(calls[1].id, "ask-" .. tool, "the popup keeps the call id")
  assert_eq(calls[1].tool, tool, "the popup names the tool")
  assert_eq(calls[1].args.script, "forbidden rm", "the popup carries the arguments")
  assert_eq(calls[1].reason, "not shown to be safe", "the popup says why the user is asked")
  assert_eq(calls[1].approval_policy, "Default", "the popup names the caller's policy")
end

-- The actor never answers for the user and ignores everything else: the
-- permission mode is the gate's concern.
do
  _test.calls_clear()
  feed(tv, { kind = "tool-gate.mode_changed", mode = "yolo" })
  feed(tv, { kind = "chat.tool.permission_request", tool = "shell.script" })
  feed(tv, { kind = "chat.tool.permission_request", id = "no-tool" })
  assert_eq(#decode_calls(), 0, "nothing is emitted for other events or malformed questions")
  feed(tv, { kind = "chat.tool.permission_request", id = "after-yolo", tool = "shell.script", args = {} })
  local calls = decode_calls()
  assert_eq(calls[1].kind, "chat.tool.popup_request", "a question is forwarded in every mode")
  for _, call in ipairs(calls) do
    assert_eq(call.kind ~= "tool.permission_response", true, "the validator never answers a question itself")
  end
end

print("tool_validator ask_test: all assertions passed")
