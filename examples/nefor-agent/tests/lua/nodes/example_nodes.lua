-- The nodes of the example config around a `mag` process that a test plays or starts, and the
-- agent's side of the providers that they ask.
--
-- `specs` are the tools that the gate has. `kind` says what is behind every provider: "openai" or
-- "chatgpt" for the client of that plugin, with the output of its program left to the test, or
-- "table" for an ordinary table that only takes requests.
--
-- Returns a function (source, body) for every message: a line of the process has the source
-- "mag", everything else is from the bus. It is handed to all actors, with everything that
-- follows from it, and the result is a list of rows, one for every message on the bus:
--
--   event       the message
--   to_mag      the lines that the config wrote to the process meanwhile
--   delivered   what the client or its program got
local check_frame, log_error, specs, kind = ...

local queue = {}
local function enqueue(payload, target)
  assert(target == nil, "expected a broadcast")
  queue[#queue + 1] = payload
  return true
end
local engine = { now = function() return "test" end, check_frame = check_frame, send = enqueue, try_send = enqueue }
nefor.engine = engine
local log = { error = log_error, warn = function() end }

nefor.log = log

local function copy(value) return nefor.json.decode(assert(nefor.json.encode(value))) end

-- === The process ===

local written -- the lines since the last look
local mag = require("nodes.mag_process")({ program = "mag-plugin", nodes = "declarations.json" }, {})
mag.child = { write = function(_, line)
  written = written or {}
  written[#written + 1] = nefor.json.decode(line)
  return true
end }

local actors = require("nodes")(mag, {
  actions = "actions",
  limits = { result_bytes = 32 * 1024, round_bytes = 96 * 1024, invalid_answers = 5 },
  compaction_policy = { kind = "Disabled" },
  has_provider = function() return true end,
  system_prompt = function(config) return config.system end,
  agent_folder = function(run_id, node_id)
    return nefor.fs.data_root() .. "/" .. run_id .. "/" .. node_id:match("^[^.]+")
  end,
  project_notice = function(folder) return "Skills of " .. folder end,
})
actors[#actors + 1] = mag

-- === The providers ===

local delivered = {}
local request_id -- of the message that is handled
local function deliver(value)
  delivered[#delivered + 1] = copy(value)
  return true
end

local function table_client()
  return {
    stream = function(_, request)
      local taken = { request_id = request_id }
      for key, field in pairs(request) do taken[key] = field end
      deliver(taken)
      return { cancel = function() end }
    end,
    models = function(_, reply) reply { models = {}, context_windows = {} } end,
  }
end

local function plugin(name)
  local function spawn()
    return { write = function(_, line) return deliver(nefor.json.decode(line).body) end }
  end
  nefor.spawn = spawn
  return require(kind).start { name = name, base_url = "http://unused" }
end

local providers = {}
local said = {} -- on the bus so far. A provider begins when somebody first asks it, and reads this

local function tell_providers(entry, body)
  local name = body.provider
  if name and not providers[name] then
    local client = kind == "table" and table_client() or plugin(name)
    providers[name] = require("runtime.provider_actor").agent_side(name, client, {})
    providers[name].read_old(said, 0)
  end
  request_id = body.request_id
  for _, side in pairs(providers) do side.handle(side.read(entry)) end
  said[#said + 1] = entry
end

-- === The bus ===

local function step(source, body)
  if source == "mag" then
    mag.on_stdout(nefor.json.encode(body))
  else
    enqueue(nefor.json.encode { type = "event", from = source, ts = "test", body = body })
  end
  local rows = nefor.json.mark_array({})
  while queue[1] do
    local entry = { origin = "step", payload = table.remove(queue, 1) }
    local event = nefor.json.decode(entry.payload)
    for _, actor in ipairs(actors) do actor.receive_msg(entry) end
    tell_providers(entry, event.body)
    rows[#rows + 1] = { event = event, to_mag = written, delivered = nefor.json.mark_array(delivered) }
    written, delivered = nil, {}
  end
  return rows
end

step("tool-gate", { kind = "tool.register", tools = specs })
return step
