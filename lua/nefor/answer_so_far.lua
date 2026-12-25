-- What a model has said of an answer that isn't whole yet. An answer can break off, and then the
-- provider asks again and the model begins from the start. Until it says something again, what
-- came before is all there is. A user who stops the model then has read that, so it is what stays
-- in the conversation (nodes/llm.lua of the example agent, lua/libs/conversation-history.lua, and
-- entry.lua of the chat for the screen).
local M = {}

function M.new() return { pieces = {}, before = "" } end

function M.says(answer, text) table.insert(answer.pieces, text) end

-- Of the attempts that broke off, the one that came furthest counts.
function M.breaks_off(answer)
  local attempt = table.concat(answer.pieces)
  if #attempt >= #answer.before then answer.before = attempt end
  answer.pieces = {}
end

function M.text(answer)
  return #answer.pieces > 0 and table.concat(answer.pieces) or answer.before
end

return M
