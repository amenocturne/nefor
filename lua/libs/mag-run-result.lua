-- Reads how a workflow ended, with the images in its result. On the bus and in a session's
-- file the result has only their names (libs/action-image.lua).

local action_image = require("libs.action-image")
local event = require("core.event")
local image_media = require("nefor.image_media")

local M = {}

-- `rows` are those of a session or of the bus, in their order, and `index` is the number of
-- the `mag.run_result` in them. Returns its body, or nil and what is wrong when a row with
-- an image is missing.
function M.read(rows, index)
  local body = event.decode(rows[index]).body
  local missing
  local function put_images(value)
    for key, item in pairs(value) do
      if image_media.is_image_reference(item) then
        local image, problem = action_image.read(rows, index, item)
        value[key], missing = image, missing or problem
      elseif type(item) == "table" then
        put_images(item)
      end
    end
  end
  put_images(body)
  if missing then return nil, missing end
  body.image_references = nil
  return body
end

return M
