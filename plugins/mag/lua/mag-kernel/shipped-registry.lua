-- The factory registry shipped with the kernel: every factory seeded once. The
-- registry is read-only after seeding and shared by every run in the VM, by
-- init.lua (the Lua graph runtime) and work-host.lua (the work host the Rust
-- runtime drives) alike.

local Registry = require("registry")
local llm = require("factories.llm")
local structured_output = require("factories.structured-output")
local nudges = require("factories.nudges")
local process = require("factories.process")

local registry = Registry.new()
local function seed(mod)
  local _, err = registry:register({ declaration = mod.declaration, construct = mod.construct })
  if err then
    error("mag-kernel: failed to register factory '" .. tostring(mod.declaration and mod.declaration.name) .. "': " .. err)
  end
end
seed(require("factories.stub"))
seed(require("factories.source"))
seed(require("factories.host-port"))
seed(llm)
seed(llm.full_turn)
seed(llm.prompt_only)
seed(structured_output)
seed(structured_output.full_turn)
seed(structured_output.prompt_only)
seed(require("factories.dynamic-each"))
seed(require("factories.dynamic-index"))
seed(require("factories.dynamic-output"))
seed(require("factories.dynamic-all"))
seed(require("factories.retry-gate"))
seed(require("factories.workflow-results"))
seed(nudges)
seed(nudges.until_completion)
seed(require("factories.options"))
seed(require("factories.run-tool"))
seed(require("factories.tool-result"))
seed(require("factories.adapter"))
seed(process.exec)
seed(process.script)
seed(require("factories.worktree-create"))
seed(require("factories.worktree-open"))

return registry
