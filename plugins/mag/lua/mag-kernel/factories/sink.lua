-- Terminality is structural: the sink has no downstream routes. It
-- proposes the final result unchanged; when the kernel owns persistence,
-- the write and completion share its first-write-wins decision.

local kinds = require("kinds")
local node_approval = require("node-approval")

local M = {}

M.declaration = {
  name = "sink",
  -- Records the run's result in the run's own output; nothing outside it.
  approval = node_approval.inert("sink"),
  type_variables = { "T" },
  semantic = {
    input={kind="variable",name="T"},
    output={kind="primitive",name="Unit"},
    inputs={
      {wire="generic-provider.TextAnswer",type={kind="variable",name="T"}},
      {wire="mag.Text",type={kind="variable",name="T"}},
      {wire="human.Approved",type={kind="variable",name="T"}},
    },
    outputs={{wire=kinds.Unit,type={kind="primitive",name="Unit"}}},
  },

  -- No authored params; terminal persistence belongs to the kernel boundary.
  params = {},

  inputs = {
    final = { "generic-provider.TextAnswer", "mag.Text", "human.Approved" },
  },

  -- Completion is kernel-synthesized; the sink itself emits no data output.
  outputs = { kinds.Unit },

  signals = {},
}

-- construct(id, params, emit, deps) -> instance
function M.construct(id, params, emit, deps)
  params = params or {}
  deps = deps or {}

  local function sign(message)
    message.from = id
    return message
  end

  local instance = { id = id }

  function instance.deliver(activation)
    activation = activation or {}
    local final = ((activation.messages or {})[1] or {}).message
    local to_persist = final
    if type(deps.writer) == "function" and not deps.persistence_owned_by_kernel then
      deps.writer(to_persist)
    end
    -- Run-complete signal: the reserved terminal MESSAGE kind for the control
    -- plane (kinds.RunComplete). Routing surfaces it as the mag.run_complete
    -- lifecycle event — two names, two channels (kinds.lua).
    emit(sign({
      kind = kinds.RunComplete,
      result = final,
      persist_result = to_persist,
      persisted = type(deps.writer) == "function",
    }))
    return { status = "ok" }
  end

  -- Readiness confirmation (actor-model.md, Lifecycle): construction happens at
  -- the first activation, so this emit coincides with beginning work.
  emit(sign({ kind = kinds.ready }))

  return instance
end

return M
