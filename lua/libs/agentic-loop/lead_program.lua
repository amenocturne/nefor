-- The lead's MAG program: the graph the lead runs in, and the only line to it.
-- MAG compiles it once and starts it once, and it stays open for the session.
--
-- Its `phase`, with what brings it there:
--
--   nil        nothing yet, or MAG could not compile it: `load` tries again
--   loading    `load`
--   loaded     mag.loaded
--   starting   `start`
--   running    mag.run_started
--   over       mag.run_result, or MAG refused to start it
--
-- A running program takes three inputs: Begin a turn, Steer it with more
-- messages, Cancel it. They are numbered, and MAG takes only the next number.
-- Nothing confirms that it took one, so they are sent without waiting and kept
-- here until a turn's end shows that they arrived. When MAG refuses one, it
-- refuses those sent after it too: `take_refused` returns them all, and their
-- numbers are free again.

local graph_protocol = require("nefor.graph_protocol")
local input_cause = require("nefor.conversation_protocol").input_cause
local envelope = require("core.envelope")
local ids = require("core.ids")
local mag_workspace = require("libs.mag-workspace")
local json = nefor.json

local M = {}

-- MAG has no absent field.
local function optional(value)
  return { present = value ~= nil, value = value or "" }
end

local function prompts(messages)
  local out = {}
  for i, message in ipairs(messages) do
    local result = message.source == "result"
    out[i] = {
      content = message.text,
      submission_ids = json.mark_array(message.request_ids),
      delivery_id = optional(message.id),
      -- The model reads both as user messages; only one is the person's word.
      input_cause = optional(result and input_cause.internal_async_completion or nil),
      authored_prompt = optional(message.source == "person" and message.text or nil),
    }
  end
  return out
end

-- `opts`: `source_dir` and `entry` of the program, `module_roots` where its
-- imports are looked up, in order, and `project_build` for MAG's build cache.
function M.new(opts, session_id)
  for _, name in ipairs({ "source_dir", "entry" }) do
    if type(opts[name]) ~= "string" or opts[name] == "" then
      return nil, "lead_program." .. name .. " must be a non-empty string"
    end
  end
  local module_roots = opts.module_roots or { opts.source_dir .. "/mag/lib" }
  if type(module_roots) ~= "table" or #module_roots == 0 then
    return nil, "lead_program.module_roots must be a non-empty list of strings"
  end
  for _, root in ipairs(module_roots) do
    if type(root) ~= "string" or root == "" then
      return nil, "lead_program.module_roots must be a non-empty list of strings"
    end
  end
  local project_build, build_error = mag_workspace.project_build_options(opts.project_build)
  if build_error then return nil, "lead_program." .. build_error.message end

  local program = { phase = nil, run_id = nil }
  local load_id, hash, binding
  local sent = {}  -- { id, number, constructor, value }, oldest first
  local number = 0 -- of the last one

  local function publish(body) envelope.emit_as("agentic-loop", "mag", body) end

  function program.load()
    if program.phase then return end
    program.phase = "loading"
    load_id = "lead-turn-load-" .. envelope.uuid_lite()
    local request = mag_workspace.compile_request(load_id, opts.source_dir, opts.entry, module_roots, project_build)
    -- MAG keeps the program and answers with its hash; the log need not carry it.
    request.keep = true
    envelope.emit("mag", request)
    nefor.log.info("agentic-loop: loading the lead's program", { source_dir = opts.source_dir, entry = opts.entry })
  end

  -- These answer whether the message was about this program.
  function program.loaded(body)
    if program.phase ~= "loading" or body.in_reply_to ~= load_id then return false end
    program.phase, hash = "loaded", body.hash
    return true
  end

  function program.load_failed(body)
    if program.phase ~= "loading" or body.in_reply_to ~= load_id then return false end
    program.phase = nil
    return true
  end

  function program.start(snapshot, conversation_id)
    program.phase = "starting"
    program.run_id = ids.mint_chat_run_id()
    binding = "lead-opening-" .. envelope.uuid_lite()
    publish(graph_protocol.execute {
      id = program.run_id, run_id = program.run_id, run_name = "lead", principal = "lead", kept = hash,
      conversation_id = conversation_id, session_id = session_id(), host_binding = binding,
      model_snapshot = snapshot,
    })
  end

  function program.started(body)
    if program.phase ~= "starting" or body.run_id ~= program.run_id then return false end
    program.phase = "running"
    return true
  end

  function program.start_refused(body)
    if program.phase ~= "starting" or body.in_reply_to ~= program.run_id then return false end
    program.phase = "over"
    return true
  end

  function program.ended(body)
    if program.phase ~= "starting" and program.phase ~= "running" or body.run_id ~= program.run_id then return false end
    program.phase = "over"
    return true
  end

  function program.lost()
    program.phase, program.run_id = "over", nil
  end

  -- === Its inputs ===

  local function send(id, constructor, value)
    number = number + 1
    -- A turn's end names the number of its Begin.
    if constructor == "Begin" then value.occurrence = number end
    sent[#sent + 1] = { id = id, number = number, constructor = constructor, value = value }
    publish(graph_protocol.host_input {
      id = id, run_id = program.run_id, session_id = session_id(), host_binding = binding, port = "person",
      packet = { occurrence = number, value = { constructor = constructor, value = value } },
    })
  end

  -- Returns the input's value. Its `occurrence` changes when it is sent again.
  function program.begin(turn_id, messages, snapshot)
    local value = { turn_id = turn_id, messages = prompts(messages), selection = {
      provider = snapshot.provider, model = snapshot.model,
      reasoning_effort = optional(snapshot.reasoning_effort), provider_options = snapshot.provider_options or {},
    } }
    send(turn_id, "Begin", value)
    return value
  end

  -- Returns the input's number.
  function program.steer(turn_id, messages)
    send("lead-steer-" .. envelope.uuid_lite(), "Steer", { turn_id = turn_id, messages = prompts(messages) })
    return number
  end

  function program.cancel(turn_id)
    send("lead-cancel-" .. envelope.uuid_lite(), "Cancel", { turn_id = turn_id, reason = "interrupted by user" })
  end

  function program.send_again(input)
    send("lead-" .. input.constructor:lower() .. "-" .. envelope.uuid_lite(), input.constructor, input.value)
  end

  function program.take_refused(id)
    for i, input in ipairs(sent) do
      if input.id == id then
        local refused = table.move(sent, i, #sent, 1, {})
        for k = i, #sent do sent[k] = nil end
        number = input.number - 1
        return refused
      end
    end
  end

  -- MAG took everything up to this number.
  function program.taken(up_to)
    while sent[1] and sent[1].number <= up_to do table.remove(sent, 1) end
  end

  return program
end

return M
