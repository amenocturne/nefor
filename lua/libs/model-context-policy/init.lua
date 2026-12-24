-- How much a model gets to see of what tools and workflows return, and how its prompt says
-- so. model-context.lua beside this folder cuts to these sizes.

local M = {
  item_limit = 32 * 1024,         -- bytes of one result
  continuation_limit = 96 * 1024, -- of all in one request
}

local INSTRUCTION = ([[## Bounded model context

Model-visible MAG and tool-result content is bounded to %d bytes per result and %d bytes combined in one continuation. If a truncation marker names a persisted output path, use its omitted zero-based half-open byte range `[start, end)` to retrieve bytes with `read_file(path=<canonical path>, offset=start, max_bytes=end-start)`. If the marker says full output is unavailable, there is no file to read.
]]):format(M.item_limit, M.continuation_limit)

-- Says it in a prompt: before the section on tools, or at the end if there is none.
function M.inject_before_tools(prompt)
  local tools_at = prompt:find("\n## Tools\n", 1, true)
  if not tools_at then return prompt .. "\n\n" .. INSTRUCTION end
  return prompt:sub(1, tools_at - 1) .. "\n\n" .. INSTRUCTION .. prompt:sub(tools_at)
end

return M
