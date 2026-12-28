-- The compiler supplies its own language guide. Here we choose what to teach
-- about our libraries, including examples the agent can import or inspect.
return function(roots)
  local nefor_book = roots.nefor .. "/book/workflows"
  local nefor_lib = roots.nefor .. "/lib"
  local example_lib = roots.example .. "/mag/lib"

  return {
    guides = {
      { title = "Nefor MAG in Five Minutes", path = nefor_book .. "/00. Nefor MAG in Five Minutes.md" },
    },
    -- Name the public modules in the prompt. The compiler can show the rest on demand.
    public_modules = {
      { path = example_lib .. "/agents.mag", purpose = "this config’s agents and model choices" },
      { path = nefor_lib .. "/nefor.mag", purpose = "common imports for workflows" },
      { path = nefor_lib .. "/nefor/contracts.mag", purpose = "agent and command data types" },
      { path = nefor_lib .. "/nefor/shell.mag", purpose = "run a shell script" },
      { path = nefor_lib .. "/nefor/process.mag", purpose = "run a program or route by exit code" },
      { path = nefor_lib .. "/nefor/path.mag", purpose = "join paths" },
      { path = nefor_lib .. "/nefor/workflow.mag", purpose = "compose nodes and handle results" },
      { path = nefor_lib .. "/nefor/branch.mag", purpose = "route by constructor" },
      { path = nefor_lib .. "/nefor/collections.mag", purpose = "work on lists discovered at runtime" },
      { path = nefor_lib .. "/nefor/loop.mag", purpose = "repeat a step" },
      { path = nefor_lib .. "/nefor/derive.mag", purpose = "connect steps by type" },
      { path = nefor_lib .. "/nefor/lens.mag", purpose = "edit nested values" },
      { path = nefor_lib .. "/nefor/preview.mag", purpose = "choose which steps to show" },
      { path = example_lib .. "/review/checks.mag", purpose = "a script-only correction loop with one retry" },
      { path = example_lib .. "/review/inferred.mag", purpose = "a reusable review loop with bounded retries" },
      { path = example_lib .. "/review/steps.mag", purpose = "the job, report and individual review steps" },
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
