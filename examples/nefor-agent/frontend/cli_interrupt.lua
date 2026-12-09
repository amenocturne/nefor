-- A headless invocation receives only the wrapper's stop intent here. Prompt,
-- answer and errors continue to use ordinary arguments and stdout/stderr.
-- The wrapper keeps this channel open until the engine exits, so the channel
-- closing means the wrapper is gone; that is a stop intent too.
local M = {}

function M.listen(channel, interrupt)
  nefor.process.connect_unix_lines(channel, function(line)
    local ok, frame = pcall(nefor.json.decode, line)
    if ok and type(frame) == "table" and frame.kind == "interrupt" then interrupt() end
  end, function() interrupt() end)
end

return M
