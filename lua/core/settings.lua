local M = {}

function M.invalid(message)
  return { code = "invalid_setting", message = message }
end

function M.required_string(value, field)
  if type(value) ~= "string" or value == "" then
    return nil, M.invalid(field .. " must be a non-empty string")
  end
  return value
end

return M
