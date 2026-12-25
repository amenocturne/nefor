-- The prompts sent so far, for the up arrow, the newest first. The state keeps
-- them in `prompt_history`, and a file keeps them for the next start.

local codec = require("frontend.chat.input_history_codec")

local M = {}

local function history_path()
  return nefor.fs.data_root() .. "/input-history"
end

-- At most `most` of them.
function M.load(most)
  local file = io.open(history_path(), "r")
  if not file then return {} end
  local prompts = {}
  for line in file:lines() do
    if #prompts == most then break end
    if line ~= "" then prompts[#prompts + 1] = codec.decode_line(line) end
  end
  file:close()
  return prompts
end

-- Write the whole file again after each prompt; it is small. Losing it is no
-- reason to stop.
function M.persist(prompts)
  local file = io.open(history_path(), "w")
  if not file then return end
  for _, prompt in ipairs(prompts) do file:write(codec.encode_line(prompt), "\n") end
  file:close()
end

return M
