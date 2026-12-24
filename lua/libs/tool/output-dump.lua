-- Results that are too long for a model. The whole text goes into a file, and the model
-- gets the beginning and the path, so that it can read on where it wants to.
local image_media = require("nefor.image_media")
local utf8_prefix = require("nefor.utf8_prefix")

local M = {}

-- Most files and command outputs are shorter. What is longer, such as a search through a
-- whole repository, would fill the context.
local LONGEST_INLINE = 32 * 1024
-- Enough to see what it is.
local BEGINNING = 4 * 1024

function M.too_long(text) return #text > LONGEST_INLINE end

-- Ids and session names come from outside, and must not lead to another folder.
local function safe_name(value) return (value:gsub("[^%w%-_]", "_")) end

-- Writes `text` to a file of `tool-results/<group>` in nefor's data folder. Returns its
-- path, or nil and why not.
function M.save(group, id, text)
  local folder = nefor.fs.data_root() .. "/tool-results/" .. safe_name(group)
  local made = nefor.fs.mkdir_p(folder)
  if not made.ok then return nil, made.error end
  -- An id can come again, also from another nefor that runs now. So each file has a folder.
  local own, err = nefor.fs.temp_dir(folder)
  if not own then return nil, err end
  local path = own .. "/" .. safe_name(id) .. ".txt"
  local written = nefor.fs.create_file(path, text)
  if not written.ok then return nil, written.error end
  return path
end

local function beginning_of(text, path)
  return ("[Output written to %s; %d bytes; truncated preview below]\n\n%s\n\n"
    .. "... [output continues; full content at %s; use read_file with offset and max_bytes to read bounded chunks] ...")
    :format(path, #text, utf8_prefix.take(text, BEGINNING), path)
end

-- `result` is the body of a `tool.result`. If its output is too long, returns a copy with
-- the beginning in its place and `output_path`.
function M.shorten(result)
  local text = result.output
  if text == nil or image_media.is_image_media(text) then return result end
  if type(text) ~= "string" then text = nefor.json.encode(text) end
  if not M.too_long(text) then return result end
  local path, err = M.save("_unscoped", result.id, text)
  if not path then
    nefor.log.warn("a long tool result could not be written to a file; the model gets all of it",
      { tool_id = result.id, error = err })
    return result
  end
  local shortened = {}
  for key, value in pairs(result) do shortened[key] = value end
  shortened.output = beginning_of(text, path)
  shortened.output_path, shortened.full_tool_output_path = path, path
  return shortened
end

return M
