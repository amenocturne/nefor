-- Convert provider descriptors from init.lua into the argv for each native
-- provider, one function per provider kind. This module selects no provider,
-- endpoint, or retry defaults. `paths` gives the example's folder (`root`) and
-- the nefor package's Lua tree (`lua_root`).

local M = {}

-- mock-plugin runs a behaviour script built on libs.mock-provider. A relative
-- script path is resolved against the example's folder.
function M.mock(binary, descriptor, paths)
  local script = descriptor.mock_script
  if script:sub(1, 1) ~= "/" then script = paths.root .. "/" .. script end
  return { binary, "--script", script, "--lua-root", paths.lua_root }
end

function M.openai(binary, descriptor)
  local command = { binary, "--name", descriptor.name, "--base-url", descriptor.base_url }
  if descriptor.model then
    command[#command + 1] = "--model"
    command[#command + 1] = descriptor.model
  end
  for _, argument in ipairs(descriptor.extra_args or {}) do
    command[#command + 1] = argument
  end
  for _, argument in ipairs(require("openai-provider").retry_args(descriptor.transport_retry)) do
    command[#command + 1] = argument
  end
  return command
end

-- No `--model` flag: chatgpt-provider fetches its model list at runtime, and
-- the person picks with `/model`.
function M.chatgpt(binary, descriptor)
  local command = { binary, "--name", descriptor.name }
  if descriptor.base_url then
    command[#command + 1] = "--base-url"
    command[#command + 1] = descriptor.base_url
  end
  if descriptor.response_headers_timeout_ms then
    command[#command + 1] = "--response-headers-timeout-ms"
    command[#command + 1] = tostring(descriptor.response_headers_timeout_ms)
  end
  if descriptor.stream_idle_timeout_ms then
    command[#command + 1] = "--stream-idle-timeout-ms"
    command[#command + 1] = tostring(descriptor.stream_idle_timeout_ms)
  end
  for _, argument in ipairs(descriptor.extra_args or {}) do
    command[#command + 1] = argument
  end
  return command
end

return M
