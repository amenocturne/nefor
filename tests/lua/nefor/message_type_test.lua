local message_type = require("nefor.message_type")

local opened = message_type.new("test.opened")
local closed = message_type.new("test.closed")
local same_kind = message_type.new("test.opened")
assert(opened.kind == "test.opened")
assert(opened ~= same_kind, "message types have identity even when wire kinds agree")

local payload = { id = "item-1", accepted = false, detail = { sequence = 2 } }
local first = opened(payload)
local second = opened(payload)
assert(first.kind == "test.opened" and getmetatable(first) == nil)
assert(first.id == "item-1" and first.accepted == false and first.detail.sequence == 2)
assert(first ~= second and first ~= payload)
first.id = "changed"
assert(second.id == "item-1" and payload.id == "item-1" and payload.kind == nil)
local conflicting_payload = { kind = "test.other" }
assert(closed(conflicting_payload).kind == "test.closed")
assert(conflicting_payload.kind == "test.other")

local function on_opened(body) return body.id end
local function on_closed(body) return body.reason end
local receive = message_type.receiver {
  [opened] = on_opened,
  [closed] = on_closed,
}
assert(receive("test.opened") == on_opened)
assert(receive("test.closed") == on_closed)
assert(receive("test.unknown") == nil)

local function other_handler() end
local other_receive = message_type.receiver { [same_kind] = other_handler }
assert(other_receive("test.opened") == other_handler)
assert(other_receive("test.closed") == nil)
assert(receive("test.opened") == on_opened)

local tool = require("nefor.tool_protocol")
local invoke = tool.addressed("custom.gate", tool.invoke)
local advertise = tool.addressed("custom.gate", tool.advertise)
local capability = tool.addressed("custom.source", tool.capability_invoke)
local invocation = invoke { id = "call-1", kind = "tool.result", args = {} }
assert(invocation.kind == "custom.gate.tool.invoke" and getmetatable(invocation) == nil)
assert(invocation.id == "call-1" and type(invocation.args) == "table")
assert(advertise.kind == "custom.gate.tools.advertise")
assert(capability.kind == "custom.source.capability.invoke")
assert(tool.capability_result { id = "call-1" }.kind == "capability.result")
assert(tool.has_addressed_kind(invocation.kind, tool.invoke))
assert(not tool.has_addressed_kind("tool.invoke", tool.invoke))
assert(not tool.has_addressed_kind("custom.gate.tool.invoke.extra", tool.invoke))
assert(not tool.has_addressed_kind("custom.gate.toolXinvoke", tool.invoke))
