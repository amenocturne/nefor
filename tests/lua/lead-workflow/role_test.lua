local fixture = _repo_root .. "/tests/lua/lead-workflow/fixtures/prompts"
local policy = require("libs.model-context-policy")
local role = require("libs.lead-workflow.role").load(fixture)

assert(policy.item_limit == 32 * 1024)
assert(policy.continuation_limit == 96 * 1024)

for _, name in ipairs({ "lead", "worker" }) do
  local file = assert(io.open(fixture .. "/" .. name .. ".md", "r"))
  local authored = assert(file:read("*a"))
  file:close()
  local prompt = role[name:upper() .. "_SYSTEM_PROMPT"]
  assert(prompt == policy.inject_before_tools(authored), "role must load the configured " .. name .. " file")
  local bound = assert(prompt:find("Bounded model context", 1, true))
  local tools = assert(prompt:find("## Tools", 1, true))
  assert(bound < tools, "bounded-context guidance must precede tool instructions")
  assert(prompt:find("32768 bytes per result", 1, true))
  assert(prompt:find("98304 bytes combined", 1, true))
  assert(prompt:find("zero-based half-open byte range", 1, true))
  assert(prompt:find("read_file(path=<canonical path>, offset=start, max_bytes=end-start)", 1, true))
end
