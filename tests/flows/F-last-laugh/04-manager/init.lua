-- Give both real Lua clients a fake transport, like the plugin lifecycle
-- tests. The MAG process that runs the supplied program is real.
local repo = assert(os.getenv("NEFOR_DEV_DIR"))
local here = repo .. "/examples/04-manager"
local host = dofile(repo .. "/examples/03-workshop/host.lua")(repo)
local manager = dofile(here .. "/run.lua")
local json = nefor.json
local alternate = [[import nefor.workflow.{source, compile_graph}
compile_graph(source("ticket", "a different result"))]]

local function service(name)
  local function spawn(options)
    local function send(kind, request, event)
      event.kind, event.request_id = kind, request.request_id
      options.on_stdout(json.encode(event))
    end
    return { write = function(_, line)
      local body = json.decode(line).body
      if body.kind ~= "completion.request" then return true end
      assert(body.model == "test" and #body.tools == 1 and body.tools[1].name == "mag")
      local last = body.messages[#body.messages]
      if last.role == "user" then
        send("tool_call", body, { id = "call", name = "mag", arguments = { program = alternate } })
        send("completed", body, { text = "" })
      else
        assert(last.role == "tool" and last.tool_call_id == "call")
        send("completed", body, { text = last.content })
      end
      return true
    end }
  end

  local path = repo .. "/plugins/" .. name .. "/lua/" .. name .. "/init.lua"
  local env = setmetatable({ nefor = { spawn = spawn, json = json } }, { __index = _G })
  package.loaded[name] = assert(loadfile(path, "t", env))(name, path)
  ---@type fun(plugins: string, provider: string, model: string): function
  local provider = dofile(here .. "/provider.lua")
  return provider(repo .. "/plugins", name, "test")
end

local function program(source)
  return function(messages, done)
    local last = messages[#messages]
    if last.role == "tool" then return done { role = "assistant", content = last.content } end
    done { role = "assistant", content = "", tool_calls = {
      { id = "call", name = "mag", arguments = { program = source } },
    } }
  end
end

local shell = [[import nefor.workflow.{compile_graph}
import nefor.shell.{script, ShellScriptParams}
import nefor.contracts.{Timeout}
compile_graph(script("forbidden", ShellScriptParams {script: "echo forbidden", cwd: ".", timeout: Timeout.Seconds(1)}))]]
local bad_worker = [[import `03-workshop`.main.{worker}
import nefor.workflow.{>>>, Node, source, compile_graph}
let bad: Node<String, String> = worker("unknown")
compile_graph(source("ticket", "who") >>> bad)]]
local pair = [[import nefor.workflow.{>>>, source, compile_graph}
import manager.{agent}
let task = source("ticket", "guest")
compile_graph(task >>> agent("first", "Read.") >>> agent("second", "Review."))]]

local function both(messages, done, id, _, root)
  if root then return program(pair)(messages, done) end
  assert(#messages == 1)
  done { role = "assistant", content = messages[1].content .. " " .. id }
end

local tests = {
  { "two agents", both, "guest first second" },
  { "openai", service("openai"), "a different result" },
  { "chatgpt", service("chatgpt"), "a different result" },
  { "repair", "mock", "whole word, ignore case" },
  { "diary", "mock", "Saturday" },
  { "compile", program("let ="), "MAG error:" },
  { "shell", program(shell), "shell-script" },
  { "path", program('artifact(read("../outside"))'), "escapes workspace" },
  { "handler", program(bad_worker), "Unknown agent" },
}

local function test(i)
  local case = tests[i]
  if not case then print("Manager checks passed.") return nefor.engine.exit(0) end
  local messages = {}
  manager.run(host, { prompt = case[1], model = case[2], messages = messages }, function(answer, err)
    assert(answer and answer:find(case[3], 1, true), err or answer)
    assert(#messages == 4 and messages[3].role == "tool")
    if case[1] == "diary" then assert(not json.encode(messages):find("Friday", 1, true)) end
    test(i + 1)
  end)
end
test(1)
