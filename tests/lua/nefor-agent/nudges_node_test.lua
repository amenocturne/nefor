-- nodes/nudges.lua of the example: when the lead's model hears of a workflow, and what it still
-- hears when the session is opened again.
local nudges = require("nodes.nudges")

local LEAD = "session/lead/lead.llm"
local INVALID_ANSWERS = 2

local function eq(actual, expected)
  if actual ~= expected then error(("expected %s, got %s"):format(tostring(expected), tostring(actual)), 2) end
end

local function texts(messages)
  local list = {}
  for i, message in ipairs(messages) do list[i] = message.content end
  return table.concat(list, " | ")
end

-- The node of a lead. `given` are the outputs of its last answer by their name, `added` what it
-- wrote into the conversation, and `turn` what it last said about a turn. `saved` are the messages of the session that is opened again.
local function agent(saved)
  local node, firings = { added = {} }, 0
  local receive, remember = nudges.new(function(message)
    if message.kind == "conversation.added" then return table.insert(node.added, message) end
    if message.kind:find("^conversation%.turn_") then node.turn = message return end
    assert(not message.error, message.error)
    node.given = {}
    for _, output in ipairs(message.outputs) do node.given[output.wire:match("[^.]+$")] = output.value end
  end, {
    limits = { invalid_answers = INVALID_ANSWERS },
    model_context = require("libs.model-context").new { result_bytes = 10000, round_bytes = 30000 },
  })
  for _, message in ipairs(saved or {}) do remember(message) end

  function node.take(port, value)
    firings, node.given = firings + 1, nil
    receive { kind = "graph.node.nudges", run_id = "lead", node_id = "lead.nudges", firing_id = "f" .. firings,
      params = { llm = "lead.llm", waits_for_workflows = false }, context = { session_id = "session" },
      input = { constructor = port, value = value } }
    return node.given.Out and texts(node.given.Out.messages)
  end
  function node.says(text) return node.take("Nudge", { text = text, submission_ids = { "s-" .. text } }) end
  function node.hear(message) receive(message) end
  function node.stop()
    receive { kind = "graph.node.cancel", reason = "interrupt", run_id = "lead", node_id = "lead.nudges" }
  end
  return node
end

local function ended(run_id, text, stopped_by_user)
  return { run_id = run_id, stopped_by_user = stopped_by_user == true, before = text, text = "", after = "",
    output_path = { present = false, value = "" } }
end
local function result(id, unreadable)
  return { call_id = id, name = "echo", content = id, size = #id, unreadable = unreadable == true,
    started_workflow = false, output_path = { present = false, value = "" } }
end

-- === When it hears of a workflow ===

local node = agent()
eq(node.says("hello"), "hello")
eq(node.given.Out.messages[1].submission_ids[1], "s-hello")
eq(node.turn.kind .. " " .. node.turn.turn, "conversation.turn_started " .. node.given.Out.turn)
node.take("Final", "Hello.")
eq(node.turn.kind .. " " .. node.turn.how, "conversation.turn_ended Final")
eq(node.turn.running_workflows, 0)
eq(node.take("WorkflowResult", ended("one", "one is done")), "one is done")
eq(node.given.Out.messages[1].workflow, "one")
node.take("Final", "I see.")

-- The user stopped one, and knows of it.
eq(node.take("WorkflowResult", ended("two", "you stopped two", true)), nil)
eq(node.says("go on"), "go on | you stopped two")
eq(node.take("WorkflowResult", ended("three", "you stopped three", true)), nil)
eq(node.take("Final", "I did."), nil)
eq(node.given.Final, "I did.")
eq(node.says("and?"), "and? | you stopped three")

-- After a stop the user has the next word. What was said and not read yet is the user's again.
eq(node.says("wait"), nil)
node.stop()
node.take("Cancelled", nil)
eq(node.take("WorkflowResult", ended("four", "four is done")), nil)
eq(node.says("now"), "now | four is done")
node.take("Final", "Yes.")
node.hear { kind = "conversation.rewound", conversation_id = LEAD, length = 9, keep = 5 }
eq(node.take("WorkflowResult", ended("five", "five is done")), nil)
eq(node.says("again"), "again | five is done")

-- === A turn that fails ===

-- What the model didn't get is in the conversation then, so nothing of it can get lost.
eq(node.says("quickly"), nil)
node.take("Failed", { code = "no_luck", message = "the service is away" })
eq(node.given.Failed.code, "no_luck")
eq(node.turn.error.code, "no_luck")
eq(node.added[1].conversation_id, LEAD)
eq(texts(node.added[1].messages), "quickly")
eq(node.says("once more"), "once more")
eq(node.take("Results", { result("a", true) }), "a")
node.take("Results", { result("b", true), result("c") })
eq(node.given.Failed.code, "invalid_tool_calls")
eq(texts(node.added[2].messages), "b | c")
eq(node.says("write it well"), "write it well")

-- === A session that is opened again ===

local function started(run_id, name, conversation_id)
  return { kind = "workflow.started", run_id = run_id, run_name = name, conversation_id = conversation_id or LEAD }
end
local function reply(value) return { kind = "mag.deferred_reply", run_id = "lead", value = value } end
local function over(run_id) return { kind = "workflow.ended", run_id = run_id } end
local function read(run_id)
  return { kind = "conversation.provider.invoke", conversation_id = LEAD,
    messages = { { role = "user", content = "it is done", workflow = run_id } } }
end

node = agent {
  started("read", "read"), reply(ended("read", "read is done")), over("read"), read("read"),
  started("quick", "quick"), over("quick"),
  started("unread", "unread"), started("of-worker", "of-worker", "session/other/reader.llm"),
  started("cut", "tests"), reply(ended("unread", "unread is done")), over("unread"),
}
eq(node.says("hello again"), "hello again | unread is done | The workflow tests: This tool was stopped halfway, so its "
  .. "work may be not done/partially done/fully done. Check before you run it again.")
eq(node.given.Out.messages[3].workflow, "cut")
