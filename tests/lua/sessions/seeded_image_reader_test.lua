-- The images of a saved session: each is in one row, and whatever is said of it has its name.
local images = require("libs.action-image")
local results = require("libs.mag-run-result")
local eq, json = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua").eq, nefor.json

local rows = { { _session = true, session_id = "s" } } -- what a session's file begins with
local function row(body)
  rows[#rows + 1] = { origin = "step", payload = json.encode { type = "event", from = "somebody", body = body } }
  return #rows
end

-- Ids start over whenever a session is opened; the name of an image doesn't come again.
local function open_session(occurrence, data)
  local image = { type = "media", media_type = "image/png", filename = "example.png", data = data }
  local reference = images.reference(image, occurrence)
  row { kind = "sessions.session_start", session_id = "s" }
  local source = row { kind = "action.result", id = "action", image_occurrence = occurrence, output = image }
  row { kind = "tool.result", id = "call", output = reference }
  local ended = row { kind = "mag.run_result", run_id = "run", status = "completed",
    result = { text = "seen", images = json.mark_array { reference } },
    image_references = json.mark_array { { path = json.mark_array { "images", 1 }, occurrence = occurrence } } }
  return { image = image, reference = reference, source = source, ended = ended }
end
local first, second = open_session("one", "Zmlyc3Q="), open_session("two", "c2Vjb25k")

for _, opening in ipairs { first, second } do
  eq(images.read(rows, #rows + 1, opening.reference), opening.image)
  eq(results.read(rows, opening.ended), { kind = "mag.run_result", run_id = "run", status = "completed",
    result = { text = "seen", images = { opening.image } } })
end

local found, problem = images.read(rows, first.source, first.reference)
eq({ found, problem }, { nil, "no earlier row has the image one" }, "only the rows before it count")
table.remove(rows, second.source)
found, problem = results.read(rows, second.ended - 1)
eq({ found, problem }, { nil, "no earlier row has the image two" })
