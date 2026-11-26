local M = {}

local function structured_text(data, json)
  if type(data) ~= "table" or data.value == nil then return nil end
  if type(json) ~= "table" or type(json.encode) ~= "function" then return nil end
  local ok, encoded = pcall(json.encode, data.value)
  if not ok or type(encoded) ~= "string" then return nil end
  return encoded
end

-- This is the single interpretation boundary for human-authored prompts.
-- Explicit presentation metadata wins over ordinary text chunks; structured
-- values alone never become prompts merely because they contain likely fields.
function M.text(message)
  if type(message) ~= "table" or message.role ~= "user" then return nil end
  if type(message.authored_prompt) == "string" then return message.authored_prompt end
  if type(message.text) == "string" and message.text ~= "" then return message.text end
  local chunks = {}
  for _, chunk in ipairs(message.chunks or {}) do
    if chunk.kind == "text" and type(chunk.data) == "string" then
      chunks[#chunks + 1] = chunk.data
    end
  end
  if #chunks > 0 then return table.concat(chunks) end
  return nil
end

function M.provider_content(message, canonical_content)
  return M.text(message) or canonical_content
end

function M.display_text(message, json)
  if type(message) ~= "table" then return "" end
  local prompt = M.text(message)
  if prompt ~= nil then return prompt end
  if type(message.text) == "string" and message.text ~= "" then return message.text end
  if type(message.structured) == "table" and #message.structured == 1 then
    return structured_text(message.structured[1], json) or ""
  end
  return ""
end

return M
