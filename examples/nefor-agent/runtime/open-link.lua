-- Open a link with the system browser rather than taking over the terminal.
local function open_link(url)
  if not url:match("^https?://") then return end
  local child, err = nefor.process.spawn {
    cmd = "/bin/sh", args = { "-c", 'if [ "$(uname -s)" = Darwin ]; then exec open "$1"; else exec xdg-open "$1"; fi', "open-link", url },
    on_stderr = nefor.log.error,
  }
  if not child then nefor.log.error("Cannot open a link: " .. err) end
end

return open_link
