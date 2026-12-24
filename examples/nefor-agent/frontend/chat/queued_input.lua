-- What the person sent and the conversation has not recorded yet.
--
-- A prompt shows at once, as an entry of the screen's own. When the conversation records it,
-- that entry becomes the recorded message. What is sent while the lead works waits together in
-- one queued entry, drawn above the input, until the lead takes some or all of it:
--
--   sent while idle ──────────────────────> sent entry ── recorded ──> message
--   sent while busy ──> queued entry ── taken ──┘
--
-- `unrecorded` of the two entries is "sent" or "queued". Each keeps everything it stands for
-- in `submissions`, a list of { id, text }, so that any part can be taken or refused.
local common = require("frontend.chat.common")
local Entry = require("frontend.chat.entry")
local transcript = require("frontend.chat.transcript")
local with = common.with
local NONE = common.NONE

local M = {}

local function find(state, unrecorded)
  return transcript.find_last(state, function(entry) return entry.unrecorded == unrecorded end)
end

local function holding(unrecorded, submissions)
  local texts = {}
  for i, submission in ipairs(submissions) do texts[i] = submission.text end
  return with(Entry.user(table.concat(texts, "\n")), { unrecorded = unrecorded, submissions = submissions })
end

function M.queued(state)
  local _, entry = find(state, "queued")
  return entry
end

function M.submit(state, submission, busy)
  local index, queued = find(state, "queued")
  if busy and index then
    return transcript.replace(state, index, holding("queued", common.appended(queued.submissions, submission)))
  end
  return transcript.push(state, holding(busy and "queued" or "sent", { submission }))
end

-- === Recorded ===

local function starts_with(submissions, ids)
  for i, id in ipairs(ids) do
    if not submissions[i] or submissions[i].id ~= id then return false end
  end
  return #ids > 0
end

-- The lead took the first of what was queued, or all of it. That moves to the end, where its
-- answer will follow; the rest goes on waiting.
local function take_queued(state, ids)
  local index, queued = find(state, "queued")
  if not index or not starts_with(queued.submissions, ids) then return state end
  local taken = { table.unpack(queued.submissions, 1, #ids) }
  local rest = { table.unpack(queued.submissions, #ids + 1) }
  if #rest == 0 then state = transcript.remove(state, index)
  else state = transcript.replace(state, index, holding("queued", rest)) end
  return transcript.push(state, holding("sent", taken))
end

-- The conversation recorded a message sent under these ids. Returns nothing when no entry on
-- screen became it.
function M.recorded(state, ids, message_id, turn_id)
  state = take_queued(state, ids)
  local index, sent = find(state, "sent")
  if not index then return nil end
  local was_recorded = {}
  for _, id in ipairs(ids) do was_recorded[id] = true end
  for _, submission in ipairs(sent.submissions) do
    if not was_recorded[submission.id] then return nil end
  end
  local message = with(Entry.user(sent.text), { message_id = message_id, turn_id = turn_id })
  return transcript.push(transcript.remove(state, index), message)
end

-- === Not recorded after all ===

-- The entry without this submission, or no entry when it held no other. Nothing when it
-- doesn't hold it.
local function without_submission(state, unrecorded, id)
  local index, entry = find(state, unrecorded)
  if not index then return nil end
  local left = {}
  for _, submission in ipairs(entry.submissions) do
    if submission.id ~= id then left[#left + 1] = submission end
  end
  if #left == #entry.submissions then return nil end
  if #left == 0 then return transcript.remove(state, index) end
  return transcript.replace(state, index, holding(unrecorded, left))
end

-- The lead refused a submission. Returns nothing when it was none of these.
function M.reject(state, id)
  local without = without_submission(state, "queued", id)
  if without then return without end
  without = without_submission(state, "sent", id)
  if not without then return nil end
  if find(without, "sent") or state.active_turn_id or state.in_flight then return without end
  return with(without, { awaiting_answer = false, turn_started_at = NONE })
end

-- Put what was queued back into the prompt, before what is typed there.
function M.restore(state)
  local index, queued = find(state, "queued")
  if not index then return state end
  return with(transcript.remove(state, index), { input_value = queued.text .. " " .. state.input_value })
end

return M
