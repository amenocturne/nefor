-- The authored prompts in prompt-sources/, read the same way in checkouts and
-- installs. Each role prompt is its own fragment followed by the shared one,
-- with the context-size instruction inserted before its tools section.
local policy = require("libs.model-context-policy")
local M = {}

local function read_fragment(root, name)
  local path = root .. "/prompt-sources/" .. name .. ".md"
  local file, open_error = io.open(path, "rb")
  if not file then
    error("runtime.prompts: cannot open " .. path .. ": " .. tostring(open_error), 0)
  end
  local content, read_error = file:read("*a")
  local closed, close_error = file:close()
  if not content or not closed then
    error("runtime.prompts: cannot read " .. path .. ": " .. tostring(read_error or close_error), 0)
  end
  content = content:match("^%s*(.-)%s*$")
  if content == "" then
    error("runtime.prompts: empty fragment at " .. path, 0)
  end
  return content
end

-- One fragment as written, such as the MAG authoring intro.
M.fragment = read_fragment

-- limits: { item_limit, continuation_limit }, stated in the prompts' context
-- instruction.
function M.load(root, limits)
  local fragments = {}
  for _, name in ipairs({ "lead", "worker", "shared" }) do
    fragments[name] = read_fragment(root, name)
  end
  local prompts = {}
  for _, role in ipairs({ "lead", "worker" }) do
    local authored = fragments[role] .. "\n\n---\n\n" .. fragments.shared .. "\n"
    prompts[role] = policy.inject_before_tools(authored, limits)
  end
  return prompts
end

return M
