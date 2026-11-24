-- Load the role prompts from a composition-selected directory.
local M = {}

-- Read a prompt file by role name. Returns the file contents on
-- success, or `nil, err_string` on failure. The loader keeps the file
-- handle scoped to this function so an open-and-forget can't leak.
local function read_prompt(prompts_dir, name)
  local path = prompts_dir .. "/" .. name .. ".md"
  local f, err = io.open(path, "r")
  if not f then
    return nil, "lead-workflow.role: cannot open " .. path .. ": " .. tostring(err)
  end
  local content = f:read("*a")
  f:close()
  if not content or content == "" then
    return nil, "lead-workflow.role: empty prompt at " .. path
  end
  return content
end

-- Failure mode: a missing prompt file is a developer error, not a
-- runtime condition. We surface a placeholder string here so the
-- module still loads (downstream code can detect the placeholder and
-- decide what to do) but the placeholder is obviously broken if it
-- ever reaches a model.
local function load_or_placeholder(prompts_dir, name)
  local content, err = read_prompt(prompts_dir, name)
  if content then return content end
  return "[lead-workflow.role: prompt '" .. name .. "' missing — " .. tostring(err) .. "]"
end

local policy = require("libs.model-context-policy")

function M.load(prompts_dir)
  local _, err = require("core.settings").required_string(prompts_dir, "lead-workflow.role prompts_dir")
  if err then return nil, err end
  return {
    LEAD_SYSTEM_PROMPT = policy.inject_before_tools(load_or_placeholder(prompts_dir, "lead")),
    WORKER_SYSTEM_PROMPT = policy.inject_before_tools(load_or_placeholder(prompts_dir, "worker")),
  }
end

return M
