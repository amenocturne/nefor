-- Files named with `@` in a prompt: `@src/main.lua`, or `@"my notes.md"` when
-- the path has spaces. While it is typed the prompt offers what the folder
-- holds; when the prompt is sent, the file's text takes the path's place.

local utf8_prefix = require("nefor.utf8_prefix")
local M = {}

-- === Completion ===
--
-- One folder at a time, as a shell does: `@src/m` offers what in `src/` starts
-- with `m`.

-- `src/ma` is `src/` and `ma`.
local function split(path)
  return path:match("^(.*/)([^/]*)$") or "", path:match("[^/]*$")
end

local function list_folder(folder, options)
  local path = folder == "" and "." or folder:sub(1, 1) == "/" and folder or "./" .. folder
  local found = {}
  -- A folder still being typed, or one that can't be read, offers nothing.
  for _, entry in ipairs(nefor.fs.list_dir(path) or {}) do
    local hidden = options.hide_dotfiles and entry.name:sub(1, 1) == "."
    if not hidden and not options.excluded_names[entry.name] then
      found[#found + 1] = { name = entry.name, is_dir = entry.is_dir }
      if #found >= options.max_entries then break end
    end
  end
  table.sort(found, function(a, b)
    if a.is_dir ~= b.is_dir then return a.is_dir end
    return a.name:lower() < b.name:lower()
  end)
  return found
end

-- A completion source for the prompt widget (see slash.lua for its fields).
function M.completion(options)
  local listed = {} -- each folder is read once
  return {
    trigger = "@",
    anchor = "word",
    source = function(typed)
      local folder = split(typed)
      listed[folder] = listed[folder] or list_folder(folder, options)
      return listed[folder]
    end,
    filter = function(entries, typed)
      local _, name = split(typed)
      local matches = {}
      for _, entry in ipairs(entries) do
        if entry.name:lower():sub(1, #name) == name:lower() then matches[#matches + 1] = entry end
      end
      return matches
    end,
    format_entry = function(entry) return entry.name .. (entry.is_dir and "/" or "") end,
    -- `token` is what is typed so far, `@` included, at the end of `value`.
    apply = function(entry, typed, value, token)
      local path = split(typed) .. entry.name .. (entry.is_dir and "/" or "")
      if path:find("%s") then path = "\"" .. path:gsub('"', '\\"') .. "\"" end
      return value:sub(1, #value - #token) .. "@" .. path
    end,
  }
end

-- === Sending ===

local INLINE_BUDGET = 16 * 1024
local TRUNCATION_MARKER = "\n... [truncated; use read_file tool for full contents] ..."

local FENCE_LANG = {
  lua = "lua", rs = "rust", md = "md", json = "json", toml = "toml",
  py = "python", js = "javascript", ts = "typescript", tsx = "tsx",
  sh = "bash", bash = "bash", yaml = "yaml", yml = "yaml",
  html = "html", css = "css", go = "go", rb = "ruby", java = "java",
}

local AUDIO = { mp3 = true, wav = true, flac = true, aif = true, aiff = true, m4a = true }

local function read_text(path)
  local file = io.open(path, "r")
  if not file then return nil end
  local data = file:read(INLINE_BUDGET + 1) or ""
  file:close()
  -- The extra byte can begin a character the budget cuts in half. Check only
  -- what would be sent: what isn't UTF-8 text can't be.
  local text, clipped = utf8_prefix.take(data, INLINE_BUDGET)
  if not utf8.len(text) then return nil end
  return clipped and text .. TRUNCATION_MARKER or text
end

-- Nothing for a path that is no text file. It then stays as it was written.
local function file_block(path)
  local extension = (path:match("%.(%w+)$") or ""):lower()
  if AUDIO[extension] then return nil end
  local text = read_text(path)
  if not text then return nil end
  return ("<file path=\"%s\">\n```%s\n%s\n```\n</file>"):format(path, FENCE_LANG[extension] or "", text)
end

function M.expand(prompt)
  prompt = prompt:gsub("@\"([^\"]+)\"", file_block):gsub("@'([^']+)'", file_block)
  return (prompt:gsub("@([^%s]+)", function(written)
    -- Punctuation after the path belongs to the sentence.
    local path = written:gsub("[%.%,;:!%?%)]+$", "")
    local block = path ~= "" and file_block(path)
    return block and block .. written:sub(#path + 1)
  end))
end

return M
