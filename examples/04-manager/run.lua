-- Every graph gets its own agents. A graph written by an agent may use the
-- same building blocks, but doesn't inherit its author's conversation.
local json = nefor.json

local function declarations(dir)
  return assert(json.decode(assert(nefor.fs.read(dir .. "/nodes.json"))))
end

local function run(host, options, finish)
  local here, workshop = host.examples .. "/04-manager", host.examples .. "/03-workshop"
  local workshop_handlers = dofile(workshop .. "/handlers.lua")
  ---@type fun(messages: table, done: function, id: string, system: string, root: boolean)
  local model = options.model
  if not model or model == "mock" then model = dofile(here .. "/mock.lua") end
  local trace = options.trace or print
  local steps = 0 -- shared by every graph this prompt starts

  local function execute(source, root, completed)
    local nodes, handlers = declarations(here), {}
    if options.workshop ~= false then
      handlers = workshop_handlers { root = workshop }
      for _, node in ipairs(declarations(workshop)) do table.insert(nodes, node) end
    end
    if root then
      for _, node in ipairs(options.extra_nodes or {}) do table.insert(nodes, node) end
      for key, handler in pairs(options.extra_handlers or {}) do handlers[key] = handler end
    end

    local agents = {}
    handlers["manager.model"] = function(firing, done)
      local id, system = firing.params.id, firing.params.system
      trace("Model: " .. id)
      local agent = agents[firing.node_id]
      if not agent then
        agent = { messages = root and id == "lead" and options.messages or {} }
        agents[firing.node_id] = agent
      end
      local messages = agent.messages
      if agent.call then
        table.insert(messages, { role = "tool", tool_call_id = agent.call, content = firing.input })
        agent.call = nil
      else
        table.insert(messages, { role = "user", content = firing.input })
      end
      if options.before_model then
        local ok, reason = options.before_model(id, root)
        if not ok then return done(nil, reason) end
      end
      model(messages, function(reply, err)
        if not reply then return done(nil, err) end
        local calls = reply.tool_calls or {}
        if #calls == 0 then
          table.insert(messages, reply)
          return done { constructor = "Answer", value = reply.content or "" }
        end
        local call = calls[1]
        local args = call.arguments
        if type(args) == "string" then args = json.decode(args) end
        if #calls ~= 1 or call.name ~= "mag" or type(args) ~= "table" or type(args.program) ~= "string" then
          return done(nil, "Expected one mag call with a program")
        end
        table.insert(messages, reply)
        agent.call = call.id
        done { constructor = "Program", value = args.program }
      end, id, system, root)
    end

    handlers["manager.mag"] = function(firing, done)
      local program = firing.input.value
      trace("MAG program:\n" .. program)
      if root and options.on_program and options.on_program(program, done) then return end
      execute(program, false, function(result, err)
        local text = err and ("MAG error: " .. tostring(err)) or json.encode(result)
        trace("MAG returned: " .. text)
        done(text)
      end)
    end

    for kind, handler in pairs(handlers) do
      handlers[kind] = function(firing, done)
        steps = steps + 1
        if steps > 32 then return done(nil, "Too many steps for one prompt") end
        handler(firing, done)
      end
    end
    host.run({ root = here, source = source, nodes = nodes, handlers = handlers, module_roots = { here .. "/lib" },
      inputs = root and { prompt = options.prompt } or nil }, completed)
  end

  execute(options.source, true, finish)
end

return { run = run }
