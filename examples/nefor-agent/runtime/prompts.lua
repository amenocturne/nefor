-- What the agents are told: the prompts of prompt-sources/ and, for those that write
-- workflows, how to write them in MAG.
--
--   lead.md or worker.md   the role
--   shared.md              what goes for both
--   (limits)               how much of a tool result a model gets to see
--   MAG                    config/mag-authoring.lua, introduced by reasoners.md
--   skills, folder         what there is to load, and where nefor was started
local model_context = require("libs.model-context")

local M = {}

-- A fragment as written. Raises when it is missing or empty.
local function read(root, name)
  local path = root .. "/prompt-sources/" .. name .. ".md"
  local file = assert(io.open(path, "rb"))
  local text = file:read("a"):match("^%s*(.-)%s*$")
  file:close()
  assert(text ~= "", path .. " is empty")
  return text
end

-- The role prompts, without what is only known when an agent starts. `limits` are those of
-- config/settings.lua.
function M.load(root, limits)
  local shared, prompts = read(root, "shared"), {}
  local context = model_context.new(limits)
  for _, role in ipairs({ "lead", "worker" }) do
    prompts[role] = context.explain_in(read(root, role) .. "\n\n---\n\n" .. shared .. "\n")
  end
  return prompts
end

local function build(root, packages, skills, limits)
  local authoring = require("config.mag-authoring") { mag = packages.mag, nefor = packages.nefor .. "/mag", example = root }
  -- Where an `import` in a workflow looks, in this order. The compiler and the prompt use
  -- the same folders.
  local module_roots = {
    { name = "mag", path = packages.mag .. "/lib" },
    { name = "nefor-mag", path = packages.nefor .. "/mag/lib" },
    { name = "config", path = root .. "/mag/lib" },
  }
  local docs, err = require("libs.mag-context").new {
    reasoner_intro = read(root, "reasoners"),
    guides = authoring.guides,
    book_path = authoring.book_path,
    module_roots = module_roots,
    public_modules = authoring.public_modules,
    toolsets = authoring.toolsets,
    trailing_sections = {
      "Nefor MAG Book: `" .. authoring.nefor_book_path .. "`",
      "\n\n# Runtime Context\n\n## Working directory\n\n`" .. nefor.engine.cwd() .. "`",
    },
  }
  if err then return nil, err end

  local prompts = M.load(root, limits)
  prompts.toolsets = docs.selected_toolsets
  prompts.workflow_tool = docs.workflow_tool
  prompts.module_roots = {}
  for i, module_root in ipairs(module_roots) do prompts.module_roots[i] = module_root.path end

  -- The whole prompt of an agent, made when it starts: a role prompt with the MAG part,
  -- the skills there are now, and `sections` from whoever starts it.
  function prompts.compose(base, opts)
    local given = opts or {}
    local whole = {}
    for name, value in pairs(given) do whole[name] = value end
    whole.trailing_sections = { table.unpack(given.trailing_sections or {}) }
    local available = skills.context()
    if available ~= "" then table.insert(whole.trailing_sections, available) end
    return docs:compose(base, whole)
  end

  -- The system prompt of an agent in a workflow with one of the roles here, or nil and what is
  -- wrong. `system` are the agent's own instructions. One that can write workflows is taught
  -- MAG, and writes them in `mag_folder`.
  function prompts.of_role(role, system, mag_folder)
    local prompt = prompts[role]
    if type(prompt) ~= "string" then return nil, ("there is no prompt for the role %q"):format(role) end
    if system:match("%S") then prompt = prompt .. "\n\n---\n\n" .. system end
    return prompts.compose(prompt, mag_folder and { workspace = mag_folder } or { mag_context = false })
  end
  return prompts
end

-- `packages` say where MAG and nefor's MAG library are, and `skills.context()` lists the
-- skills an agent can load. A file that is missing or malformed is an error.
function M.new(root, packages, skills, limits)
  local ok, prompts, err = pcall(build, root, packages, skills, limits)
  if not ok then return nil, { code = "invalid_prompts", message = tostring(prompts) } end
  return prompts, err
end

return M
