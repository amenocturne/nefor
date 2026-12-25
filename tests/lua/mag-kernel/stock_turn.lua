-- The nodes of the example config around a `mag` process that a test plays or starts.
--
-- Returns a function (source, body) for every message: a line of the process has the
-- source "mag", everything else is from the bus. It is handed to the config's own actors,
-- with all that follows from it, and the result is a list of rows, one for every message
-- on the bus:
--
--   event            the message
--   private_append   the fact that the message is only the receipt of
--   to_mag           the lines the config wrote to the process meanwhile
--   delivered        what a provider was sent
return function(settlements, specs, kind, canonical_test_handle)
  local registered = {}
  for _, spec in ipairs(specs) do registered[spec.name] = true end
  local private, written = {}, nil
  local mag = require("nodes.mag_process")({}, {
    publish = function(env)
      local sent = settlements.publish(env)
      if sent then private[env.body.fact.event_id] = env.body end
      return sent
    end,
  }, { wire_open = function() return true end })
  local actors = require("nodes")(mag, {
    actions = "actions", registered_tools = registered,
    limits = { result_bytes = 32 * 1024, round_bytes = 96 * 1024, invalid_answers = 5 },
    system_prompt = function(config) return config.system end,
    agent_folder = function(run_id, node_id)
      return nefor.fs.data_root() .. "/" .. run_id .. "/" .. node_id:match("^[^.]+")
    end,
    project_notice = function(folder) return "Skills of " .. folder end,
  })
  local queue
  local function enqueue(payload, target)
    assert(target == nil, "expected a broadcast")
    queue[#queue + 1] = payload
    return true
  end
  local engine = nefor.engine
  local send, try_send = engine.send, engine.try_send
  mag.child = {}
  function mag.child:write(line)
    written = written or {}
    written[#written + 1] = nefor.json.decode(line)
    return true
  end
  return function(source, body)
    local rows = nefor.json.mark_array({})
    queue = {}
    engine.try_send = enqueue
    engine.send = enqueue
    if source == "mag" then mag.on_stdout(nefor.json.encode(body))
    else enqueue(nefor.json.encode { type = "event", from = source, ts = "test", body = body }) end
    local i = 1
    while i <= #queue do
      local payload = queue[i]
      local env = nefor.json.decode(payload)
      local id = env.body.event_id
      local row = { event = env, private_append = private[id] }
      if id then private[id] = nil end
      rows[i] = row
      engine.send = enqueue
      for _, actor in ipairs(actors) do actor.receive_msg { origin = "step", payload = payload } end
      mag.receive_msg { origin = "step", payload = payload }
      row.to_mag, written = written, nil
      engine.send = send
      if env.from ~= "conversation-manager" and env.body.kind ~= "tool.result" then
        local result = canonical_test_handle(env.from, env.body, kind, payload)
        for _, event in ipairs(result.events) do enqueue(nefor.json.encode(event)) end
        row.delivered = result.delivered
      end
      i = i + 1
    end
    engine.try_send = try_send
    queue = nil
    assert(not next(private), "missing private settlement observation")
    return rows
  end
end
