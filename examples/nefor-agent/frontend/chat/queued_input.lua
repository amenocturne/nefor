-- What the user sent and the lead has not read yet.
--
-- A prompt shows at once, as an entry of the screen's own. When the lead's model reads it, that
-- entry becomes one of the conversation. What is sent while the lead works waits together in one
-- queued entry, drawn above the input:
--
--   sent while idle ──> sent entry ────┬── read ──> prompt
--   sent while busy ──> queued entry ──┘
--
-- `unread` of the two entries is "sent" or "queued". Each keeps everything it stands for
-- in `submissions`, a list of { id, text }, so that any part can be taken.
local common = require("frontend.chat.common")
local Entry = require("frontend.chat.entry")
local transcript = require("frontend.chat.transcript")
local with = common.with

local M = {}

local function holding(unread, submissions)
  local texts = {}
  for i, submission in ipairs(submissions) do texts[i] = submission.text end
  return with(Entry.user(table.concat(texts, "\n")), { unread = unread, submissions = submissions })
end

function M.queued(state)
  local _, entry = state.entries:find("queued")
  return entry
end

function M.submit(state, submission, busy)
  local index, queued = state.entries:find("queued")
  if busy and index then
    return transcript.replace(state, index, holding("queued", common.appended(queued.submissions, submission)))
  end
  return transcript.push(state, holding(busy and "queued" or "sent", { submission }))
end

-- The entry of this kind without the submissions with these ids, or no entry when it held no
-- others.
local function without(state, unread, ids)
  local index, entry = state.entries:find(unread)
  if not index then return state end
  local left = {}
  for _, submission in ipairs(entry.submissions) do
    if not ids[submission.id] then left[#left + 1] = submission end
  end
  if #left == #entry.submissions then return state end
  if #left == 0 then return transcript.remove(state, index) end
  return transcript.replace(state, index, holding(unread, left))
end

-- The model reads this message, which has this place in the conversation. Its answer will follow,
-- so it goes to the end.
function M.read(state, message, place)
  local ids = {}
  for _, id in ipairs(message.submission_ids or {}) do ids[id] = true end
  state = without(without(state, "queued", ids), "sent", ids)
  return transcript.push(state, with(Entry.user(message.content), { place = place }))
end

-- Nobody will read any of it, and it doesn't come back.
function M.forget(state)
  for _, unread in ipairs { "queued", "sent" } do
    local index = state.entries:find(unread)
    if index then state = transcript.remove(state, index) end
  end
  return state
end

-- Put what was queued back into the prompt, before what is typed there. With `also_sent`, what
-- was sent and nobody will read any more goes before that.
function M.restore(state, also_sent)
  for _, unread in ipairs { "queued", also_sent and "sent" or nil } do
    local index, entry = state.entries:find(unread)
    if index then
      state = with(transcript.remove(state, index), { input_value = entry.text .. " " .. state.input_value })
    end
  end
  return state
end

return M
