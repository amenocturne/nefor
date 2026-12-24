-- A prompt says how much of a result the model gets to see, before it says what tools there are.
local policy = require("libs.model-context-policy")
local eq = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua").eq

for prompt, expected in pairs {
  ["# Role\n\nHelp.\n\n## Tools\n\nread_file"] = { "# Role", "## Bounded", "## Tools" },
  ["# Role\n\nHelp."] = { "# Role", "## Bounded" },
} do
  local headings = {}
  for heading in ("\n" .. policy.inject_before_tools(prompt)):gmatch("\n(#+ %w+)") do headings[#headings + 1] = heading end
  eq(headings, expected)
end
assert(policy.inject_before_tools(""):find(policy.item_limit .. " bytes per result", 1, true))
