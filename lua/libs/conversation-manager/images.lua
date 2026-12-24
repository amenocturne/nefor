-- The images in a conversation, and the rows that have their bytes.
--
-- An image can be megabytes, so a session has it once, in the row that brought it. That is
-- the `action.result` of the tool that read a file, and there it has a name, `occurrence`;
-- or, if a tool returned the image itself, the request to record that, and then the id of
-- the fact is its name. The recorded fact only says which image it was, and whoever adds up
-- the facts puts the bytes back in.

local action = require("nefor.action_protocol")
local media = require("nefor.image_media")
local protocol = require("nefor.conversation_protocol")

local M = {}

-- The image that a fact has, if it has one.
local function image_of(fact)
  local value
  if fact.kind == "tool_result_recorded" then value = fact.result
  elseif fact.kind == "content_chunk_appended" then value = fact.chunk.data end
  return media.is_image(value) and value or nil
end

-- A copy of the fact with this image in place of its own.
local function with_image(fact, image)
  local copy = {}
  for key, value in pairs(fact) do copy[key] = value end
  if fact.kind == "tool_result_recorded" then copy.result = image
  else copy.chunk = { kind = fact.chunk.kind, data = image } end
  return copy
end

-- The fact as it goes over the bus and into the file: without the bytes.
function M.described(fact)
  local image = image_of(fact)
  if not image then return fact end
  return with_image(fact, { type = "media", media_type = image.media_type, filename = image.filename,
    occurrence = image.occurrence })
end

function M.new()
  local bytes = {} -- by the name of the image
  local images = {}

  -- Remembers the image that a message brings, if it does.
  function images:keep(body)
    if body.kind == action.result.kind and body.image_occurrence then
      bytes[body.image_occurrence] = body.output.data
    elseif body.kind == protocol.fact_append.kind and body.fact then
      local image = image_of(body.fact)
      if image and image.data then bytes[body.fact.event_id] = image.data end
    end
  end

  -- The fact with its image in it; or nil and why not, when no message has brought that.
  function images:whole(fact)
    local image = image_of(fact)
    if not image or image.data then return fact end
    local data = bytes[image.occurrence or fact.event_id]
    if not data then return nil, { code = "missing_image_occurrence" } end
    return with_image(fact, { type = "media", media_type = image.media_type, filename = image.filename, data = data })
  end

  return images
end

return M
