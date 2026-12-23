-- Open a link with the system browser rather than taking over the terminal.
local function open_link(url)
  if not url:match("^https?://") then return end
  local child, err = nefor.spawn {
    command = { "/bin/sh", "-c", 'if [ "$(uname -s)" = Darwin ]; then exec open "$1"; else exec xdg-open "$1"; fi', "open-link", url },
    on_stderr = function(line) nefor.log.error("open-link: " .. line) end,
  }
  if child then child:close() else nefor.log.error("Cannot open a link: " .. err) end
end

return open_link
