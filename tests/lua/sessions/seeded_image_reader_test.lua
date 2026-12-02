local images = require("libs.action-image")
local results = require("libs.mag-run-result")
local replay = require("libs.sessions.replay")
local json = nefor.json

local saved = {}
local function append(from, body, target, origin, envelope_type)
  local index = #saved + 1
  saved[index] = { origin = origin or "step", target = target, ts = "2026-05-04T00:00:00.000Z",
    payload = json.encode { type = envelope_type or "event", from = from, body = body } }
  return index
end

local function control(kind, producer, resume)
  return { kind = "sessions." .. kind, session_id = "session", producer_id = producer,
    from_resume = kind == "session_start" and resume ~= nil or nil, resume_id = resume }
end

local function record_image(producer, data, between_request_and_result)
  -- Local IDs repeat across engines, but the result occurrence does not.
  local invocation = { run_id = "run", tool_call_id = "call", actor_id = "actor", capability_id = "capability" }
  local output = { type = "media", media_type = "image/png", filename = "example.png", data = data }
  local occurrence = producer .. "-occurrence"
  local reference = images.reference(output, occurrence)
  append("mag", { kind = "files.tool.invoke", name = "read_image", id = "capability", from = "actor",
    invocation = invocation, file_approval = {} })
  append("mag", { kind = "files.file.execute", name = "read_image", id = "capability", from = "actor",
    invocation = invocation, subscribed = true, sequence = 1 })
  append("files", { kind = "action.request", operation = "read_image", id = "action", executor = "executor",
    image_reference = true, tool_source = { name = "files", id = "capability" } })
  if between_request_and_result then between_request_and_result() end
  local settlement = append("executor", { kind = "action.result", id = "action", caller = "files",
    image_occurrence = occurrence, output = output })
  append("files", { kind = "tool.result", id = "capability", name = "read_image", output = reference })
  local terminal = append("mag", { kind = "mag.run_result", status = "completed", run_id = "run", result = { image = reference },
    image_references = json.mark_array { { path = json.mark_array { "image" }, occurrence = occurrence,
      capability_id = "capability", tool_call_id = "call" } } })
  return { settlement = settlement, terminal = terminal, reference = reference, data = data }
end

local first_start = append("sessions", control("session_start", "first"))
local first = record_image("first", "Zmlyc3Q=")
-- A cooperative opening can leave a replay.start persisted before the process dies.
append("sessions", control("session_start", "first", "warm"))
append("sessions", control("replay.start", "first", "warm"))
local second_start = append("sessions", control("session_start", "second", "cold-2"))
append("sessions", control("resume_ended", "second", "cold-2"))
local second = record_image("second", "c2Vjb25k", function()
  local malformed = control("session_start", "malformed", "lookalike")
  malformed.request_id = false
  append("sessions", malformed)
  append("sessions", control("session_start", "targeted"), "files")
  append("other", control("session_start", "foreign"))
  append("sessions", control("session_start", "wrong-origin"), nil, "engine")
  append("sessions", control("session_start", "wrong-envelope"), nil, nil, "response")
end)

-- The cold prefix is all original JSONL rows (no header or cooperative copies).
-- The seed binding marks each original historical without replaying it.
local seeded = {}
for i, row in ipairs(saved) do
  seeded[i] = { origin = row.origin, target = row.target, ts = row.ts, payload = row.payload, historical = true }
  local envelope = json.decode(row.payload)
  assert(replay.bus_control(seeded[i], envelope) == nil, "historical row acquired live control")
  if i == first_start or i == second_start then
    assert(replay.bus_control(row, envelope) == "sessions.session_start")
  end
end
local jsonl = saved
saved = seeded
append("sessions", control("session_start", "third", "cold-3"))
append("sessions", control("resume_ended", "third", "cold-3"))

local failures = {}
local function check_rows(label, rows)
  for _, image in ipairs { first, second } do
    local standalone, standalone_err = images.read(rows, #rows + 1, image.reference)
    local terminal, terminal_err = results.read(rows, image.terminal)
    for reader, actual in pairs { standalone = standalone or standalone_err or false,
      terminal = terminal and terminal.result.image or terminal_err or false } do
      if type(actual) ~= "table" or actual.data ~= image.data or actual.filename ~= image.reference.filename
          or actual.media_type ~= image.reference.media_type then
        failures[#failures + 1] = label .. " " .. reader .. " " .. image.reference.occurrence .. ": " .. tostring(actual)
      end
    end
    for i, row in ipairs(rows) do
      assert((row.payload:find(image.data, 1, true) ~= nil) == (i == image.settlement), "unexpected image byte copy")
    end
    local raw = json.decode(rows[image.terminal].payload).body.result.image
    assert(raw.occurrence == image.reference.occurrence and raw.data == nil)
  end
end
check_rows("JSONL", jsonl)
check_rows("seeded bus", seeded)
assert(#failures == 0, table.concat(failures, "\n"))
