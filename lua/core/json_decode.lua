-- Adjacent bus consumers often parse the same payload. Keep only the most
-- recent parse, never a history-sized cache. Each caller still owns its tables;
-- only immutable strings are shared, including large tool output strings.
-- Returns nil and an error for invalid JSON, as `nefor.json.decode` does.
local json = nefor.json
local json_data = require("nefor.json_copy")

-- The most recent parse, for all consumers together.
-- ast-grep-ignore: changing-file-variable
local previous_payload, previous_value

local M = {}

-- The parse itself, for a reader deciding whether a row is any of its
-- business. Nothing in it may be changed or kept: the next reader gets the
-- same tables. A resume folds the whole session through several readers, and
-- copying every row for each of them costs far more than the parse.
function M.shared(payload)
  if payload ~= previous_payload or previous_payload == nil then
    local value, err = json.decode(payload)
    if value == nil then return nil, err end
    previous_payload, previous_value = payload, value
  end
  return previous_value
end

function M.owned(payload)
  local value, err = M.shared(payload)
  if value == nil then return nil, err end
  return json_data.copy(value)
end

return M
