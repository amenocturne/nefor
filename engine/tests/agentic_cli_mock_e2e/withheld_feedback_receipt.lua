-- Test only: allow canonical writes and all but one live receipt. Termination
-- enters through the broker separately from the native MAG egress hook.
local codec = nefor.json
local env_api = require("core.envelope")
local deliver_feedback_witness = mag.to_plugin
local tool_messages, result, probe = {}, nil, nil
mag.to_plugin = function(envs)
  local inputs, held = {}, nil
  for _, env in ipairs(envs) do
    local b = env.body
    local e = b.event
    local omit = false
    if not probe and not env.replay and env.from == "conversation-manager"
        and b.kind == "conversation.fact.recorded" and b.duplicate == false and type(e) == "table" then
      if e.kind == "message_started" and e.role == "tool" then
        tool_messages[e.actor_id] = e
      elseif not result and e.kind == "tool_result_recorded" and e.allocation == "continuation" then
        local started = tool_messages[e.actor_id]
        if started and e.run_id == started.run_id and e.conversation_id == started.conversation_id
            and e.turn_id == started.turn_id then
          result = { message_id = started.message_id, run_id = e.run_id, turn_id = e.turn_id,
            actor_id = e.actor_id, conversation_id = e.conversation_id, event_id = e.event_id }
        end
      elseif result and e.kind == "message_completed" and e.message_id == result.message_id
          and e.run_id == result.run_id and e.conversation_id == result.conversation_id
          and e.turn_id == result.turn_id and e.actor_id == result.actor_id then
        omit = true
        probe = { kind = "fixture.feedback_receipt_withheld", run_id = e.run_id, withheld_id = e.event_id,
          result_id = result.event_id, message_id = e.message_id, session_id = b.session_id }
        held = probe
      end
    end
    if not omit then inputs[#inputs+1] = env end
  end
  if #inputs > 0 then deliver_feedback_witness(inputs) end
  if held then env_api.emit_as("feedback-witness-egress", nil, held) end
end

local drove, original = false, {}
nefor.bus.on_entry(function(entry, attached)
  if drove or attached or entry.historical or entry.target ~= nil or entry.origin ~= "step" then return end
  local env = codec.decode(entry.payload)
  local b = env.body
  if env.from == "mag" and b.kind == "mag.arrival" and b.wire == "generic-tool.ToolHandle" then
    assert(not original[b.run_id], "expected a single tool batch for the live run")
    original[b.run_id] = assert(b.arrival_id)
    return
  end
  if env.from ~= "feedback-witness-egress" or b.kind ~= "fixture.feedback_receipt_withheld" then return end
  local arrival = assert(original[b.run_id], "original arrival was not observed before missing receipt")
  local ordinal = assert(tonumber(arrival:match("^arrival:(%d+)$")))
  local sessions = os.getenv("NEFOR_SESSIONS_DIR") or assert(os.getenv("XDG_DATA_HOME")) .. "/nefor/sessions"
  local expected = sessions .. "/" .. assert(b.session_id) .. "/mag/runs/" .. b.run_id .. "/@arrival-" .. ordinal .. ".output"
  local file, _, code = io.open(expected, "rb")
  if file then file:close(); error("original artifact already exists before the orderly kill") end
  assert(code == 2, "must observe ENOENT, not an inaccessible artifact")
  env_api.emit_as("feedback-witness-driver", nil, { kind = "fixture.original_arrival_absent_before_kill",
    run_id = b.run_id, arrival_id = arrival, ordinal = ordinal, output_path = expected })
  drove = true
  env_api.emit_as("feedback-witness-driver", "mag", { kind = "mag.kill_run", run_id = env.body.run_id })
end)
