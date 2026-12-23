-- Open a link with the system browser rather than taking over the terminal.
local OPEN = [[
if [ "$(uname -s)" = Darwin ]; then
  exec open "$1"
else
  exec xdg-open "$1"
fi
]]

local function open_link(url)
  if not url:match("^https?://") then return end

  local child, err = nefor.spawn {
    command = { "/bin/sh", "-c", OPEN, "open-link", url },
    on_stderr = function(line) nefor.log.error("open-link: " .. line) end,
  }
  if not child then
    nefor.log.error("Cannot open a link: " .. err)
    return
  end
  child:close()
end

return open_link
