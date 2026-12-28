-- What a model has said of an answer that isn't whole yet. An answer can break off, and then the
-- provider asks again and the model begins from the start. Until it says something again, what
-- came before is all there is. When the user stops the model then, or the answer fails for good,
-- the user has read that, so it is what stays in the conversation (nodes/llm.lua of the example
-- agent, lua/libs/conversation-history/init.lua, and entry.lua of the chat for the screen).
local M = {}

function M.new() return { pieces = {}, before = "" } end

function M.says(answer, text) table.insert(answer.pieces, text) end

-- Of the attempts that broke off, the one that came furthest counts.
function M.breaks_off(answer)
  local attempt = table.concat(answer.pieces)
  if #attempt >= #answer.before then answer.before = attempt end
  answer.pieces = {}
end

-- The first of these texts in which there is something to read, or "". Some models begin with an
-- empty line, and some services refuse an answer that has nothing else.
function M.first_readable(...)
  for _, text in ipairs { ... } do
    if text:find("%S") then return text end
  end
  return ""
end

function M.text(answer)
  return M.first_readable(table.concat(answer.pieces), answer.before)
end

return M
