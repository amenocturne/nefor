-- Process-local custody of deferred, already-serialized arrival files.
-- This table provides no receipt authority. The caller must independently
-- prove fresh acceptance before discarding a snapshot. Handles and scopes are
-- table identities, never data for a routed payload or public event.
local M = {}

local function snapshot(captured)
  return { bytes = captured.bytes, path = captured.path, dir = captured.dir, relpath = captured.relpath }
end

function M.new(max_count, max_bytes, write_fallback)
  local pending, count, bytes = {}, 0, 0
  local scopes = setmetatable({}, { __mode = "k" })
  local store = {}

  function store.hold(scope, ordinal, captured)
    assert(type(scope) == "table" and math.type(ordinal) == "integer")
    local length = #captured.bytes
    local state = scopes[scope]
    if count >= max_count or length > max_bytes - bytes
        or (state and (state.sealed or state.active or state.ordinals[ordinal])) then return nil end
    if not state then state = { ordinals = {} }; scopes[scope] = state end
    local handle = {}
    pending[handle] = { scope = scope, ordinal = ordinal, captured = snapshot(captured), length = length }
    state.ordinals[ordinal] = handle
    count, bytes = count + 1, bytes + length
    return handle
  end

  local function release(handle, slot)
    pending[handle] = nil
    scopes[slot.scope].ordinals[slot.ordinal] = nil
    count, bytes = count - 1, bytes - slot.length
  end

  local function find(scope, handle)
    local slot = pending[handle]
    if slot and rawequal(slot.scope, scope) and not scopes[scope].active then return slot end
  end

  function store.discard_accepted(scope, handle)
    local slot = find(scope, handle)
    if not slot or scopes[scope].sealed then return false end
    release(handle, slot)
    return true
  end

  -- A writer returns "written", evidence; "terminal", reason (e.g. collision);
  -- or "retry", reason. Throws and unknown outcomes retain custody as well.
  -- Run the callback while the scope is busy and the bytes are still charged.
  local function write(scope, handle, slot)
    local ok, outcome, detail = pcall(write_fallback, scope, slot.ordinal, snapshot(slot.captured))
    if not ok then return "retry", outcome end
    if outcome == "written" or outcome == "terminal" then
      release(handle, slot)
      return outcome, detail
    end
    if outcome == "retry" then return outcome, detail end
    return "retry", "invalid fallback disposition"
  end

  function store.fallback(scope, handle)
    local slot = find(scope, handle)
    if not slot then return "missing" end
    local state = scopes[scope]
    state.active = true
    local outcome, detail = write(scope, handle, slot)
    state.active = nil
    return outcome, detail
  end

  -- Seal terminal scopes even when empty. A retry can drain again; no new
  -- snapshot or acceptance is allowed to change the outcome while draining.
  function store.drain(scope)
    assert(type(scope) == "table")
    local state = scopes[scope]
    if not state then state = { ordinals = {} }; scopes[scope] = state end
    if state.active then return nil, "scope busy" end
    state.sealed, state.active = true, true
    local order, failed = {}, {}
    for ordinal in pairs(state.ordinals) do order[#order + 1] = ordinal end
    table.sort(order)
    for _, ordinal in ipairs(order) do
      local handle = state.ordinals[ordinal]
      local outcome, detail = write(scope, handle, pending[handle])
      if outcome ~= "written" then failed[#failed + 1] = { ordinal = ordinal, outcome = outcome, detail = detail } end
    end
    state.active = nil
    return failed
  end

  -- At the final run teardown, inaccessible storage cannot be retried by
  -- that run. Callers must drain and report failures before abandoning.
  function store.abandon(scope)
    local state = scopes[scope]
    if not state or state.active then return end
    for _, handle in pairs(state.ordinals) do release(handle, pending[handle]) end
  end

  return store
end

return M
