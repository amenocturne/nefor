-- The model the lead answers with, as the person chose it.
--
--   ask ──> chat.model.set ──> provider ──> accepted: the lead's next turn uses it
--                                      └──> refused: nothing changes
--
-- A turn keeps the model it began with.

local session_protocol = require("nefor.session_protocol")
local model_snapshot = require("nefor.model_snapshot")
local envelope = require("core.envelope")

local M = {}

local function nonempty(value)
  if type(value) == "string" and value ~= "" then return value end
end

-- `opts` are the loop's own. `changed()` is called after every change the
-- person makes.
function M.new(opts, changed)
  local selected = { provider = opts.provider, model = nonempty(opts.model),
    reasoning_effort = nonempty(opts.reasoning_effort) }
  local asked -- { provider, model }
  local model = {}

  function model.current()
    return { provider = selected.provider, model = selected.model, reasoning_effort = selected.reasoning_effort }
  end

  -- All that a run needs to know of its model, which the config decides.
  function model.snapshot()
    local snapshot, err = opts.resolve_model_snapshot(model.current())
    if err then return nil, err end
    local copy, problem = model_snapshot.copy(snapshot)
    if not copy then return nil, "invalid model snapshot: " .. problem end
    return copy
  end

  function model.ask(body)
    if nonempty(body.provider) and nonempty(body.model) then
      asked = { provider = body.provider, model = body.model }
    end
  end

  -- Whether this answers what was asked: a provider also names its model when
  -- it starts.
  local function answered(body)
    if not asked or body.provider ~= asked.provider or body.model ~= asked.model then return false end
    asked = nil
    return true
  end

  function model.accepted(body)
    if not answered(body) then return end
    -- An effort means something only to its own provider.
    local kept = body.provider == selected.provider and selected.reasoning_effort or nil
    selected = { provider = body.provider, model = body.model,
      reasoning_effort = nonempty(body.reasoning_effort) or kept }
    changed()
  end

  model.refused = answered

  function model.set_effort(body)
    local effort = nonempty(body.effort)
    if not effort or (body.provider and body.provider ~= selected.provider) then return end
    selected.reasoning_effort = effort
    changed()
    envelope.emit_as("agentic-loop", nil, session_protocol.reasoning_selection_ack { provider = selected.provider, effort = effort })
  end

  -- A resumed session goes on with the model of its last turn, except for what
  -- the person chose when they started nefor.
  function model.restore(saved)
    if not saved then return end
    local chosen = opts.resume_overrides or {}
    local provider = chosen.provider or saved.provider
    local effort = chosen.reasoning_effort or saved.reasoning_effort
    if provider ~= saved.provider then effort = selected.reasoning_effort end
    selected = { provider = provider, model = chosen.model or saved.model, reasoning_effort = effort }
    envelope.emit_as("agentic-loop", nil, session_protocol.model_selection_ack { provider = selected.provider, model = selected.model,
      reasoning_effort = selected.reasoning_effort, selection_origin = "session_history",
      session_id = opts.current_session_id(), resume_id = opts.resume_id })
  end

  return model
end

return M
