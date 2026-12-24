-- Who called a tool. MAG writes it into the call as `invocation`; these check that it is
-- complete and agrees with the call.
local approval = require("nefor.tool_approval")

local M = {}

local REQUIRED = { "session_id", "run_id", "run_scope", "actor_id", "capability_id", "principal" }

local function is_text(value) return type(value) == "string" and value ~= "" end

-- Returns the fields that say who it is, or nil and what is wrong.
function M.validate(invocation)
  if type(invocation) ~= "table" then return nil, "missing invocation provenance" end
  local caller = {}
  for _, field in ipairs(REQUIRED) do
    if not is_text(invocation[field]) then return nil, "invalid invocation provenance field " .. field end
    caller[field] = invocation[field]
  end
  if caller.principal ~= "lead" and caller.principal ~= "subagent" then
    return nil, "unknown invocation principal"
  end
  local scope = caller.run_scope .. "/"
  if caller.capability_id:sub(1, #scope) ~= scope or caller.capability_id == scope then
    return nil, "capability id contradicts run scope"
  end
  if invocation.creator_policy ~= nil and not approval.is_policy(invocation.creator_policy) then
    return nil, "invalid invocation provenance field creator_policy"
  end
  if invocation.conversation_id ~= nil and not is_text(invocation.conversation_id) then
    return nil, "invalid invocation provenance field conversation_id"
  end
  caller.creator_policy, caller.conversation_id = invocation.creator_policy, invocation.conversation_id
  return caller
end

-- The same for a call that starts a workflow, as it comes from the gate. It has to be a
-- call of this session, by an agent whose policy is known.
function M.validate_gate_call(body, session_id)
  local caller, problem = M.validate(body.invocation)
  if not caller then return nil, problem end
  if not is_text(body.id) or caller.capability_id ~= body.caller_id or caller.actor_id ~= body.from then
    return nil, "invocation does not match the gate's call correlation"
  end
  if not is_text(session_id) or caller.session_id ~= session_id then
    return nil, "invocation session is no longer active"
  end
  if not caller.creator_policy then return nil, "missing invocation creator policy" end
  return caller
end

return M
