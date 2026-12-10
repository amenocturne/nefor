-- Canonical composition policy for model-visible continuation content.
-- Mechanisms consume this table; they do not restate its limits.

local M = {
  item_limit = 32 * 1024,
  continuation_limit = 96 * 1024,
}

-- `limits` ({ item_limit, continuation_limit }) defaults to this module's.
function M.instruction(limits)
  limits = limits or M
  return string.format([[## Bounded model context

Model-visible MAG and tool-result content is bounded to %d bytes per result and %d bytes combined in one continuation. If a truncation marker names a persisted output path, use its omitted zero-based half-open byte range `[start, end)` to retrieve bytes with `read_file(path=<canonical path>, offset=start, max_bytes=end-start)`. If the marker says full output is unavailable, there is no file to read.
]], limits.item_limit, limits.continuation_limit)
end

function M.inject_before_tools(prompt, limits)
  local heading = "\n## Tools\n"
  local start = prompt:find(heading, 1, true)
  if not start then
    return prompt .. "\n\n" .. M.instruction(limits)
  end
  return prompt:sub(1, start - 1) .. "\n\n" .. M.instruction(limits) .. prompt:sub(start)
end

return M
