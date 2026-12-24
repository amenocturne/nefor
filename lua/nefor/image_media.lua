local M = {}

-- An image, with or without its bytes.
function M.is_image(value)
  return type(value) == "table" and value.type == "media"
    and type(value.media_type) == "string" and value.media_type:sub(1, 6) == "image/"
end

-- The image itself.
function M.is_image_media(value)
  return M.is_image(value) and type(value.data) == "string" and value.data ~= ""
end

-- The name of an image that an earlier message carries.
function M.is_image_reference(value)
  return M.is_image(value) and value.data == nil and type(value.occurrence) == "string" and value.occurrence ~= ""
end

return M
