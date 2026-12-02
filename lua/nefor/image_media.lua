local M = {}

function M.is_image_media(value)
  return type(value) == "table"
    and value.type == "media"
    and type(value.media_type) == "string"
    and value.media_type:sub(1, 6) == "image/"
    and type(value.data) == "string"
    and value.data ~= ""
end

function M.is_image_reference(value)
  return type(value) == "table" and value.type == "media"
    and type(value.media_type) == "string" and value.media_type:sub(1, 6) == "image/"
    and value.data == nil and type(value.occurrence) == "string" and value.occurrence ~= ""
end

return M
