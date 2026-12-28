-- One MAG process per graph. A step can run another graph and give its
-- answer back to the first one without sharing declarations or pending calls.
local bin = assert(nefor.engine.executable()):match("^(.*)/")
local fs = nefor.fs

-- A graph comes from a file in root, or as MAG source. A private folder
-- keeps two generated programs with the same filename apart.
local function run(repo, client, options, finish)
  local mag, scratch, ended
  local root, entry = options.root, options.entry or "main.mag"
  local started = false
  local function stop(value, err)
    if ended then return end
    ended = true
    if mag then mag.child:close() end
    if scratch then fs.remove_dir_all(scratch) end
    -- A caller can fall back if nothing ran. After the first firing,
    -- starting another graph could do the same work twice.
    finish(value, err, started)
  end

  local function tell(body)
    local sent, err = mag.tell("workshop", body)
    if not sent then stop(nil, err.message) end
  end

  -- A node can be visited again. Answer the particular visit (firing)
  -- that asked, even if the answer came from another process.
  local function fire(request)
    local handle = options.handlers and options.handlers[request.kind]
    if not handle then return stop(nil, "No handler for " .. request.kind) end
    local answered = false
    local function done(value, err)
      if answered or ended then return end
      answered = true
      local reply = { kind = "graph.node.done", run_id = request.run_id,
        node_id = request.node_id, firing_id = request.firing_id }
      if err or value == nil then
        reply.error = tostring(err or ("Missing answer from " .. request.node_id))
      else
        reply.outputs = { { wire = "out", value = value } }
      end
      tell(reply)
    end
    local ok, err = pcall(handle, request, done)
    if not ok then done(nil, err) end
  end

  local function receive(body)
    if ended then return end
    if body.kind == "mag.hello" then
      -- Only this plugin knows which factories it can run. Give the
      -- program their contracts under the names it read from nodes.json.
      local inputs = {}
      for key, value in pairs(options.inputs or {}) do inputs[key] = value end
      inputs.factories = {}
      for _, contract in ipairs(body.factory_contracts) do
        inputs.factories[contract.implementation] = contract
      end
      local roots = { repo .. "/plugins/mag/lib", repo .. "/examples", root }
      for _, folder in ipairs(options.module_roots or {}) do roots[#roots + 1] = folder end
      tell { kind = "mag.load", id = "load", source_dir = root, entry = entry,
        module_roots = roots, inputs = inputs, keep = true }
    elseif body.kind == "mag.error" then
      stop(nil, body.message)
    elseif body.kind == "mag.loaded" then
      -- MAG keeps the checked program. Its hash is enough to start it.
      tell { kind = "mag.execute", id = "run", kept = body.hash, session_id = "workshop" }
    elseif body.kind == "mag.run_started" then
      started = true
    elseif body.kind == "mag.run_result" then
      if body.status == "completed" then return stop(body.result.value) end
      stop(nil, body.error or body.status)
    elseif body.firing_id and body.node_id then
      fire(body)
    end
  end

  local function start()
    local nodes = options.nodes
    if options.source or type(nodes) == "table" then
      local data = fs.data_root()
      assert(fs.mkdir_p(data))
      scratch = assert(fs.temp_dir(data))
      if options.source then
        root, entry = scratch, "main.mag"
        assert(fs.write_file(root .. "/" .. entry, options.source))
      end
      if type(nodes) == "table" then
        local path = scratch .. "/nodes.json"
        assert(fs.write_file(path, assert(nefor.json.encode(nodes))))
        nodes = path
      end
    end
    mag = assert(client.start {
      program = bin .. "/mag-plugin", nodes = nodes,
      on_message = receive,
      on_exit = function(code) stop(nil, "MAG stopped with code " .. tostring(code)) end,
    })
  end

  local ok, err = pcall(start)
  if not ok then stop(nil, tostring(err)) end
end

-- Set up the checkout once, even when one workflow starts another.
return function(repo)
  package.path = repo .. "/plugins/nefor-pm/lua/?/init.lua;" .. package.path
  -- With dev, setup uses the checkout as it stands. If a folder is missing,
  -- setup returns nil and the path in its error, which assert passes on.
  assert(require("nefor-pm").setup {
    { repo, dev = repo },
    { repo, dev = repo, folder = "plugins/mag" },
  })
  local client = require("mag-plugin")
  return {
    examples = repo .. "/examples",
    run = function(options, finish) run(repo, client, options, finish) end,
  }
end
