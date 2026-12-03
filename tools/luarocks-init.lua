-- LuaRocks 3.13 captures platform probes via os.tmpname(), which can write
-- to /tmp despite TMPDIR. Read these probes through a pipe instead. Install
-- the adapter before cfg loads, without replacing Lua's general temp API.
local original_require = require
require = function(name)
  local module = original_require(name)
  if name == "luarocks.core.util" then
    require = original_require
    module.popen_read = function(command, format)
      local pipe = io.popen(command, "r")
      if not pipe then return "" end
      local output = pipe:read(format or "*l")
      pipe:close()
      return output or ""
    end
  end
  return module
end

local luke_tmpdir = os.getenv("NEFOR_LUKE_TMPDIR")
if luke_tmpdir and luke_tmpdir:sub(1, 1) == "/" and arg and arg[0] == "build-aux/luke" then
  -- Luke appends .c to some names. Reserve a directory atomically so the
  -- base name and its siblings are exclusive until preparation cleans staging.
  local template = luke_tmpdir .. "/luke.XXXXXX"
  local quoted = "'" .. template:gsub("'", "'\\''") .. "'"
  os.tmpname = function()
    local pipe = assert(io.popen("mktemp -d " .. quoted, "r"))
    local dir = pipe:read("*l")
    assert(pipe:close() and dir, "cannot reserve a Luke temporary directory in " .. luke_tmpdir)
    local name = dir .. "/" .. dir:match("[^/]+$")
    local file = assert(io.open(name, "w"))
    assert(file:close())
    return name
  end
end
