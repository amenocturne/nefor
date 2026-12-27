-- What agents that can write workflows learn about MAG, in the order they read it. It is
-- most of their prompt; runtime/prompts.lua adds it to the role. `roots` are the folders
-- of MAG, of nefor's MAG library and of this config.
return function(roots)
  local core_book = roots.mag .. "/book/01. core"
  local nefor_book = roots.nefor .. "/book/02. nefor"
  local nefor_lib = roots.nefor .. "/lib"
  local example_lib = roots.example .. "/mag/lib"

  return {
    -- In the prompt as they are.
    guides = {
      { title = "MAG in Five Minutes", path = core_book .. "/00. MAG in Five Minutes.md" },
      { title = "Nefor MAG in Five Minutes", path = nefor_book .. "/00. Nefor MAG in Five Minutes.md" },
    },
    -- Only named, to look something up.
    book_path = core_book .. "/README.md",
    nefor_book_path = nefor_book .. "/README.md",
    -- What a workflow can import. Those every workflow needs are in the prompt too; with
    -- `embed = false` only the path is. A module that isn't here isn't mentioned.
    public_modules = {
      example_lib .. "/agents.mag",
      nefor_lib .. "/nefor/contracts.mag",
      nefor_lib .. "/nefor/shell.mag",
      { path = nefor_lib .. "/nefor.mag", embed = false },
      { path = nefor_lib .. "/nefor/workflow.mag", embed = false },
      { path = nefor_lib .. "/nefor/branch.mag", embed = false },
      { path = nefor_lib .. "/nefor/derive.mag", embed = false },
      { path = nefor_lib .. "/nefor/lens.mag", embed = false },
      { path = nefor_lib .. "/nefor/preview.mag", embed = false },
      { path = example_lib .. "/review/inferred.mag", embed = false },
      { path = example_lib .. "/review/steps.mag", embed = false },
      { path = nefor_lib .. "/nefor/collections.mag", embed = false },
      { path = nefor_lib .. "/nefor/process.mag", embed = false },
      { path = nefor_lib .. "/nefor/path.mag", embed = false },
      { path = nefor_lib .. "/nefor/loop.mag", embed = false },
    },
    -- What agents may be given. Each set has its tools and its approval policy in the
    -- file, and the start checks that the tools exist. The last one is the lead's own and
    -- isn't offered to workflows.
    toolsets = {
      manifest = example_lib .. "/nefor/toolsets.json",
      names = {
        { key = "read_only", name = "nefor.read_only_tools" },
        { key = "general", name = "nefor.general_tools" },
        { key = "lead", name = "lead", ambient = false },
      },
    },
  }
end
