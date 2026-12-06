-- One instance per opted-in composition. The broker owns all ordering;
-- these tables only join admitted bytes to occurrences in its existing log.
local M = {}

function M.new(new_fold, admit_wire)
  local openings, emitted = {}, {}
  local selected = setmetatable({}, { __mode = "k" })
  local receipt = {}

  function receipt.prepare(plan, check_wire)
    local prepared = {}
    local outputs, input
    local admit_frame_wire = admit_wire()
    local function admit(payload, target, derived)
      local wire, reason = admit_frame_wire(payload, target, derived, function(...) check_wire(input, ...) end)
      if reason then error(("session line %d: %s"):format(input.line, reason), 0) end
      return wire
    end
    local function output(_, payload)
      check_wire(input, "manager replay step", payload)
      outputs[#outputs + 1] = { payload = payload, wire = admit(payload, nil, true) }
    end
    local fold = new_fold(output)
    local function prepare(frame)
      input, outputs = frame, {}
      local wire = admit(frame.payload, frame.target, false)
      fold { origin = "step", payload = frame.payload, target = frame.target }
      prepared[frame] = { wire = wire, outputs = outputs }
    end
    prepare(plan.start)
    if plan.loading then prepare(plan.loading) end
    for _, chunk in ipairs(plan.chunks) do
      for _, frame in ipairs(chunk) do prepare(frame) end
    end
    prepare(plan.done)
    return prepared
  end

  function receipt.publish(plan, frame)
    local admitted = assert(plan.receipts[frame])
    local index, failure = nefor.engine.try_send_indexed(frame.payload, frame.target)
    if not index then return nil, failure end
    if frame == plan.start then
      plan.opening_index = index
      openings[index] = { plan = plan, pending = {} }
    end
    assert(plan.opening_index)
    plan.receipts[frame] = nil
    emitted[index] = admitted.wire
    if #admitted.outputs > 0 then
      openings[plan.opening_index].pending[index] = { outputs = admitted.outputs, line = frame.line }
    end
    return true
  end

  function receipt.abort(plan)
    plan.receipts, plan.fail = nil, nil
    if plan.opening_index then openings[plan.opening_index] = nil end
  end

  function receipt.opening(index)
    if openings[index] then return index end
  end

  function receipt.complete(plan)
    local opening = openings[plan.opening_index]
    return opening and next(opening.pending) == nil
  end

  function receipt.finish(opening)
    openings[opening] = nil
  end

  function receipt.project(opening, index, project, encode_at)
    local current = openings[opening]
    if not current then return end -- abort retired this opening
    local pending = current.pending
    local item = pending[index]
    local outputs = item and item.outputs or {}
    local function verify_and_publish()
      local ordinal = 0
      project(function(body)
        ordinal = ordinal + 1
        local output = assert(outputs[ordinal], "unplanned replay projection")
        local planned = nefor.json.decode(output.payload)
        assert(encode_at(planned.ts, body) == output.payload, "replay projection changed after admission")
      end)
      assert(ordinal == #outputs, "planned replay projection missing")
      for _, output in ipairs(outputs) do
        local appended, failure = nefor.engine.try_send_indexed(output.payload)
        if not appended then return failure end
        emitted[appended] = output.wire
      end
    end
    local ok, failure = pcall(verify_and_publish)
    if not ok or failure then
      current.plan.fail("manager replay projection", failure, item and item.line)
      return
    end
    pending[index] = nil
  end

  -- Called only after route selection, in either scan. The read-only bridge
  -- receives this scan's decoded body object, not a row reconstructed by value.
  function receipt.select(env, origin, index)
    local wire = emitted[index]
    selected[env.body] = wire and wire[origin]
  end

  function receipt.wire(env)
    return selected[env.body]
  end

  return receipt
end

return M
