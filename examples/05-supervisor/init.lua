-- The Last Laugh's manager can hire help with mag(program). What if
-- that same tool could propose a new program for the manager itself?
--
-- Read main.mag first. Only the supervisor can ask you a question.
-- Its children get the manager's nodes and a meter, never this keyboard.
local root = NEFOR_CONFIG_DIR
local repo = assert(os.getenv("NEFOR_DEV_DIR"),
  "Set NEFOR_DEV_DIR to the Nefor checkout or run 'just run-example 05-supervisor'")
local examples = repo .. "/examples/"
local host = dofile(examples .. "03-workshop/host.lua")(repo)
local ask = dofile(examples .. "03-workshop/ask.lua")
local manager = dofile(examples .. "04-manager/run.lua")
local original = assert(nefor.fs.read(examples .. "04-manager/main.mag"))
local model = require("mock")
local meter = assert(nefor.json.decode(assert(nefor.fs.read(root .. "/usage.json"))))

local function shift()
  -- A new graph starts with the existing conversation and the same tab.
  -- Six is what the club can afford. A manager can spend less.
  local messages, spent, limit = {}, 0, 6
  local closed = "Closed for the night. The call budget is spent."

  -- The new graph decides whether to take another order.
  local function usage(firing, done)
    limit = math.min(limit, firing.params.limit)
    print(("Usage: %d of %d calls spent."):format(spent, limit))
    if spent >= limit then return done { constructor = "Stop", value = closed } end
    done { constructor = "Run", value = firing.input }
  end

  local function run(program, prompt, on_program, finish)
    -- One order can cost several calls. Charge each before asking
    -- the model, including calls inside a hired agent's graph.
    local refused
    local function charge(id)
      if spent >= limit then
        refused = refused or ("No call left for " .. id .. ".")
        return nil, refused
      end
      spent = spent + 1
      print(("Call %d: %s"):format(spent, id))
      return true
    end

    print("You: " .. prompt)
    manager.run(host, {
      source = program, prompt = prompt, messages = messages,
      model = model, workshop = false, before_model = charge,
      extra_nodes = meter, extra_handlers = { ["lead.usage"] = usage },
      on_program = on_program, trace = function() end,
    }, function(answer, err, started)
      if refused then return finish(refused .. " " .. closed) end
      finish(answer, err, started)
    end)
  end

  local function propose(firing, done)
    -- For this request mag saves the proposal without running it. Wait
    -- for the manager to finish the turn before even showing the choice.
    local proposal
    local function stage(program, reply)
      proposal = program
      reply("Proposed")
      return true
    end
    run(firing.input, "Remember Vera. Propose a way to spend less.", stage, function(answer, err)
      if err then return done(nil, err) end
      print("Manager: " .. answer)
      done(proposal)
    end)
  end

  local function user(firing, done)
    print("\nProposed manager:\n" .. firing.input)
    print("Replace the manager with this program? Type yes to approve.")
    io.stdout:flush()
    ask(function(text)
      if text == "yes" then
        print("Approved.")
        done { constructor = "Replace", value = firing.input }
      else
        print("Keeping the original manager.")
        done { constructor = "Keep", value = nefor.json.decode("null") }
      end
    end)
  end

  local function turn(firing, done)
    local function take_order(program)
      run(program, firing.params.prompt, nil, function(answer, err, started)
        -- A program that didn't compile never took the order. Never
        -- repeat it if the manager has already started doing the work.
        if err and program ~= original and not started then
          print("Cannot start the proposal: " .. err)
          print("Keeping the original manager.")
          return take_order(original)
        end
        if err then return done(nil, err) end
        if type(answer) ~= "string" then return done(nil, "Expected a message from the manager.") end
        print("Manager: " .. answer)
        done(program)
      end)
    end
    take_order(firing.input)
  end

  host.run({
    root = root, nodes = root .. "/nodes.json", inputs = { original = original },
    handlers = { ["supervisor.propose"] = propose, ["supervisor.user"] = user, ["supervisor.turn"] = turn },
  }, function(_, err)
    if err then
      print("Supervisor error: " .. err)
      return nefor.engine.exit(1)
    end
    print(("Shift over. Calls spent: %d."):format(spent))
    nefor.engine.exit(0)
  end)
end

shift()
