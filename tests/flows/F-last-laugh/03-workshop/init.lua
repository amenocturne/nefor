-- An outer graph pauses while this very workshop runs. When the inner
-- compile fails, the same callback must give the error to the outer graph.
local repo = assert(os.getenv("NEFOR_DEV_DIR"))
local here = repo .. "/examples/03-workshop"
local host = dofile(here .. "/host.lua")(repo)
---@type fun(host: table, options: table, finish: function)
local workshop = dofile(here .. "/run.lua")
local nodes = nefor.json.decode(assert(nefor.fs.read(here .. "/nodes.json")))
local source = [[
import nefor.workflow.{>>>, Node, compile_graph, source}
import `03-workshop`.main.{worker, Report}

let delegate: Node<String, Report> = worker("job")
compile_graph(source("request", host_input("entry", type_tag<String>())) >>> delegate)
]]

local function run(entry, handlers, finish)
  host.run({ nodes = nodes, source = source, handlers = handlers, inputs = { entry = entry } }, finish)
end

local function delegate(firing, done)
  workshop(host, { source = firing.input }, function(value, err, started)
    if err then assert(not started) else assert(started) end
    done(value, err)
  end)
end

local function missing_factory()
  local incomplete = {}
  for _, node in ipairs(nodes) do
    if node.name ~= "visitors" then table.insert(incomplete, node) end
  end
  host.run({ root = here, nodes = incomplete }, function(_, err, started)
    assert(not started and err:find("missing field visitors", 1, true), err)
    print("Missing visitors factory prevented the workshop from starting.")
    nefor.engine.exit(0)
  end)
end

local handlers = { ["workshop.agent"] = delegate }
local entry = assert(nefor.fs.read(here .. "/main.mag"))
run(entry, handlers, function(report, err)
  assert(not err and report.ok and report.message == "whole word, ignore case", err)
  run("let =", handlers, function(_, problem, started)
    -- The inner program failed to compile. The outer one had already begun.
    assert(started and problem and problem ~= "")
    run(entry, {}, function(_, unavailable)
      assert(unavailable:find("No handler for workshop.agent", 1, true))
      print("Nested graph, compiler error and unknown handler passed.")
      missing_factory()
    end)
  end)
end)
