-- The workshop can answer another workflow as easily as the person
-- who started it. Its caller decides what to do with the report.
return function(host, options, finish)
  local here = host.examples .. "/03-workshop"
  local handlers = dofile(here .. "/handlers.lua")
  host.run({
    root = here, nodes = here .. "/nodes.json",
    handlers = handlers { root = here, reviewer = options.reviewer, retries = options.retries },
    source = options.source, inputs = options.inputs, module_roots = options.module_roots,
  }, finish)
end
