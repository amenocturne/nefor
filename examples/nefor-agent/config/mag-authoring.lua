-- What the example teaches agents that can author MAG workflows, in prompt order.
-- The composition supplies the installed package and example paths; this file
-- selects references without reading them or constructing any actors.
return function(roots)
  local core_book = roots.mag .. "/book/01. core"
  local nefor_book = roots.nefor .. "/book/02. nefor"
  local nefor_lib = roots.nefor .. "/lib"
  local example_lib = roots.example .. "/mag/lib"

  return {
    guides = {
      { title = "MAG in Five Minutes", path = core_book .. "/00. MAG in Five Minutes.md" },
      { title = "Nefor MAG in Five Minutes", path = nefor_book .. "/00. Nefor MAG in Five Minutes.md" },
    },
    book_path = core_book .. "/README.md",
    nefor_book_path = nefor_book .. "/README.md",
    -- Embed the modules every workflow is written against. List the other
    -- public modules by path only so authors can read them when needed.
    public_modules = {
      example_lib .. "/agents.mag",
      nefor_lib .. "/nefor/contracts.mag",
      nefor_lib .. "/nefor/shell.mag",
      { path = nefor_lib .. "/nefor.mag", embed = false },
      { path = nefor_lib .. "/nefor/workflow.mag", embed = false },
      { path = nefor_lib .. "/nefor/process.mag", embed = false },
      { path = nefor_lib .. "/nefor/path.mag", embed = false },
      { path = nefor_lib .. "/nefor/worktree.mag", embed = false },
      { path = nefor_lib .. "/nefor/collections.mag", embed = false },
      { path = nefor_lib .. "/nefor/retry.mag", embed = false },
      { path = nefor_lib .. "/nefor/actors.mag", embed = false },
    },
    toolsets = {
      manifest = example_lib .. "/nefor/toolsets.json",
      names = {
        { key = "read_only", name = "nefor.read_only_tools" },
        { key = "general", name = "nefor.general_tools" },
        -- Check the lead's tools at startup without advertising this toolset.
        { key = "lead", name = "lead", ambient = false },
      },
    },
  }
end
