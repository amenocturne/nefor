-- tests/lua/mag-kernel/flow_test.lua — factory-level unit tests for the
-- sink factory.
--
-- Driven from `executor/tests/example_mag_kernel_test.rs` (same harness as
-- factory_test.lua): a bare Lua VM with a stub `nefor.log` and package.path
-- pointed at `plugins/mag/lua/mag-kernel/`.
--
-- These tests exercise the factories directly — construct an instance, feed it
-- activation messages, assert what it emits. No routing, no fold, no cycle
-- execution (a sibling owns routing; full-cycle e2e comes later).

local Registry = require("registry")
local sink     = require("factories.sink")

-- ------------------------------------------------------------------
-- helpers
-- ------------------------------------------------------------------

local function assert_eq(actual, expected, msg)
  if actual ~= expected then
    error(string.format(
      "assertion failed: %s\n  expected: %s\n  actual:   %s",
      msg or "values differ", tostring(expected), tostring(actual)), 2)
  end
end

local function assert_true(cond, msg)
  if not cond then error("assertion failed: " .. (msg or "(no message)"), 2) end
end

-- Capturing emit sink standing in for the kernel's outbound.
local function capture()
  local out = {}
  return out, function(message) out[#out + 1] = message end
end

local function find_kind(msgs, kind)
  for _, m in ipairs(msgs) do
    if m.kind == kind then return m end
  end
  return nil
end

-- Build a single-input graph activation (routing.lua, the kernel⇄factory
-- contract): one delivered { from, tag, message } triple. The sink
-- has a single input.
local function single(from, tag, message)
  return { shape = "single", messages = { { from = from, tag = tag, message = message } } }
end

-- ==================================================================
-- the sink declares a well-formed contract and registers
-- ==================================================================

do
  local reg = Registry.new()
  local decl, err = reg:register({ declaration = sink.declaration, construct = sink.construct })
  assert_true(decl ~= nil and err == nil,
    "factory " .. tostring(sink.declaration.name) .. " registers cleanly: " .. tostring(err))

  -- The sink's only declared output is the kernel completion wire; it emits no
  -- routable data output.
  assert_eq(#reg:declaration("sink").outputs, 1, "sink declares one completion output")
  assert_eq(reg:declaration("sink").outputs[1], "mag.Unit", "sink completion output")
end

-- ==================================================================
-- sink: persists via the injected writer and emits run-complete
-- ==================================================================

do
  local msgs, emit = capture()

  -- The kernel-injected persistence seam, stubbed as a capturing writer. It
  -- travels in `deps`, distinct from the authored (empty) `params`.
  local persisted = {}
  local writer = function(final) persisted[#persisted + 1] = final end

  local inst = sink.construct("sink", {}, emit, { writer = writer })
  local ready = find_kind(msgs, "mag.ready")
  assert_true(ready ~= nil and ready.from == "sink", "sink emits an id-signed ready")

  local done_completion = inst.deliver(single("up", "generic-provider.TextAnswer",
    { kind = "generic-provider.TextAnswer", text = "the final answer" }))
  assert_eq(done_completion.status, "ok", "synchronous sink returns a successful completion")

  assert_eq(#persisted, 1, "sink persisted the final output via the injected writer")
  assert_eq(persisted[1].text, "the final answer", "writer received the final output")

  local done = find_kind(msgs, "mag.RunComplete")
  assert_true(done ~= nil, "sink emits the run-complete signal")
  assert_eq(done.from, "sink", "run-complete is id-signed")
  assert_eq(done.persisted, true, "run-complete flags that the output was persisted")
  assert_eq(done.result.text, "the final answer", "run-complete carries the result")
end

-- ==================================================================
-- sink: terminal results carry no parallel conversation reconstruction data.
-- ==================================================================

do
  local msgs, emit = capture()
  local persisted = {}
  local writer = function(final) persisted[#persisted + 1] = final end

  local inst = sink.construct("sink", {}, emit, { writer = writer })
  inst.deliver(single("up", "generic-provider.TextAnswer", {
    kind = "generic-provider.TextAnswer",
    text = "the answer",
  }))

  assert_eq(persisted[1].text, "the answer", "writer received the final output")
  assert_eq(persisted[1].transcript_delta, nil, "the result has no transcript metadata")
  local done = find_kind(msgs, "mag.RunComplete")
  assert_eq(done.result.text, "the answer", "run-complete carries the result")
  assert_eq(done.result.transcript_delta, nil,
    "run-complete does not reconstruct conversation history")
end

-- ==================================================================
-- sink: deps.writer is injected through registry:construct — kernel-side
-- capabilities travel in `deps`, threaded past the authored params
-- ==================================================================

do
  local reg = Registry.new()
  reg:register({ declaration = sink.declaration, construct = sink.construct })

  local msgs, emit = capture()
  local persisted = {}
  local writer = function(final) persisted[#persisted + 1] = final end

  -- registry:construct(name, id, params, emit, deps) — params authored empty,
  -- the writer injected via deps.
  local inst, cerr = reg:construct("sink", "sink", {}, emit, { writer = writer })
  assert_true(inst ~= nil and cerr == nil, "sink constructs through the registry with deps")

  inst.deliver(single("up", "generic-provider.TextAnswer",
    { kind = "generic-provider.TextAnswer", text = "through the registry" }))

  assert_eq(#persisted, 1, "registry-threaded deps.writer received the final output")
  assert_eq(persisted[1].text, "through the registry",
    "the writer injected via registry:construct persisted the result")
  local done = find_kind(msgs, "mag.RunComplete")
  assert_eq(done.persisted, true, "run-complete flags persisted when the deps writer is wired")
end

-- ==================================================================
-- sink: without an injected writer, persistence is skipped and flagged
-- (a mis-wired kernel is observable, not silent)
-- ==================================================================

do
  local msgs, emit = capture()
  local inst = sink.construct("sink", {}, emit, {}) -- no writer in deps
  inst.deliver(single("up", "generic-provider.TextAnswer",
    { kind = "generic-provider.TextAnswer", text = "x" }))
  local done = find_kind(msgs, "mag.RunComplete")
  assert_true(done ~= nil, "sink still signals completion without a writer")
  assert_eq(done.persisted, false, "run-complete flags persisted=false when no writer wired")
end
print("mag-kernel flow_test: all assertions passed")
