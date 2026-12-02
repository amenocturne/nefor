local images = require("libs.action-image")
local results = require("libs.mag-run-result")
local rows = {}
local function append(from, body)
  local row = { origin = "step", ts = #rows + 1,
    payload = nefor.json.encode { type = "event", from = from, body = body } }
  rows[#rows + 1] = row
  return row
end
local function boundary(kind)
  append("sessions", { kind = kind, session_id = "resumed", producer_id = "producer", resume_id = "opening" })
end

append("sessions", { kind = "sessions.session_start", session_id = "resumed", producer_id = "producer",
  from_resume = true, resume_id = "opening" })
boundary("sessions.replay.start")
append("fixture", { kind = "fixture.saved" })
boundary("sessions.replay.end")

local invocation = { run_id = "run", tool_call_id = "call", actor_id = "actor", capability_id = "capability" }
local output = { type = "media", media_type = "image/png", filename = "example.png", data = "aW1hZ2U=" }
local reference = images.reference(output, "occurrence")
append("mag", { kind = "files.tool.invoke", name = "read_image", id = "capability", from = "actor",
  invocation = invocation, file_approval = {} })
append("mag", { kind = "files.file.execute", name = "read_image", id = "capability", from = "actor",
  invocation = invocation, subscribed = true, sequence = 1 })
append("files", { kind = "action.request", operation = "read_image", id = "action", executor = "executor",
  image_reference = true, tool_source = { name = "files", id = "capability" } })
local malformed = append("sessions", { kind = "sessions.session_start", session_id = "resumed",
  producer_id = "not-the-producer", from_resume = true, resume_id = "not-the-opening", request_id = false })
local settlement = { kind = "action.result", id = "action", caller = "files", image_occurrence = "occurrence", output = output }
boundary("sessions.replay.start")
append("executor", settlement) -- projected duplicate must not become live evidence
boundary("sessions.replay.end")
append("executor", settlement)
append("files", { kind = "tool.result", id = "capability", name = "read_image", output = reference })
append("mag", { kind = "mag.run_result", status = "completed", run_id = "run", result = { image = reference },
  image_references = nefor.json.mark_array { { path = nefor.json.mark_array { "image" },
    occurrence = "occurrence", capability_id = "capability", tool_call_id = "call" } } })

local original = malformed.payload
assert(assert(images.read(rows, #rows, reference)).data == output.data)
assert(assert(results.read(rows, #rows)).result.image.data == output.data)
assert(rows[8] == malformed and malformed.payload == original, "ordinary row is not rewritten")

-- A genuine producer change at the same position still cuts off both readbacks.
local genuine = nefor.json.decode(original)
genuine.body.request_id = nil
rows[8] = { origin = "step", ts = malformed.ts, payload = nefor.json.encode(genuine) }
assert(images.read(rows, #rows, reference) == nil)
assert(results.read(rows, #rows) == nil)
