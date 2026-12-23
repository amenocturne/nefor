-- The tools an agent uses to write, check, start and stop MAG workflows, and
-- what becomes of the workflows it starts.
--
--   mag-write-file   writes a MAG file in the agent's own folder
--   mag-preview      compiles one and shows the nodes it would run
--   mag-apply        runs one
--   mag-status       says how workflows are doing
--   mag-terminate    stops one
--
-- MAG compiles and runs. This actor asks it to, on the bus, and remembers who
-- waits for the answer. Starting a workflow takes these steps:
--
--   tool gate ── prepare ─► the file is written
--                           MAG compiles it, review.lua judges its nodes
--             ◄─ prepared ─ safe, unsure or denied
--   (runs it, asks the person, or refuses)
--             ── invoke ──► MAG starts exactly what was judged
--             ◄─ result ─── how it ended, if it was quick; else a receipt,
--                           and how it ended is told later
--
-- Three things can be open at a time, each until one message closes it: a
-- compile, until MAG answers it; a call, until it has a result or is cancelled;
-- and a workflow, until MAG says how it ended. The files beside this one:
--
--   tools.lua             what a model reads about the tools
--   review.lua            whether a workflow may start
--   run-registry.lua      the workflows started since the session was opened
--   terminal-history.lua  those that ended before that
--   role.lua              the prompts of the lead and the workers

local chat_protocol = require("nefor.chat_protocol")
local graph = require("nefor.graph_protocol")
local session_protocol = require("nefor.session_protocol")
local tool_protocol = require("nefor.tool_protocol")
local chat_emitter = require("libs.chat-emitter")
local envelope = require("core.envelope")
local event = require("core.event")
local mag = require("libs.mag-workspace")
local model_context = require("libs.model-context")
local model_snapshot = require("nefor.model_snapshot")
local output_file = require("libs.tool.output-dump")
local result_text = require("nefor.mag_result_text")
local review = require("libs.lead-workflow.review")
local Registry = require("libs.lead-workflow.run-registry")
local run_projection = require("nefor.mag_run_projection")
local SavedRuns = require("libs.lead-workflow.terminal-history")
local tool = require("libs.tool")
local tools = require("libs.lead-workflow.tools")
local utf8_prefix = require("nefor.utf8_prefix")
local KEPT_RUNS = require("nefor.terminal_mag").limit

local SOURCE = "lead-workflow"

-- A workflow that ends within this time is the result of the mag-apply call
-- itself. An extra model turn would take longer than waiting for it.
local QUICK_S = 3
local STOP_S = 30
-- Results arrive by themselves, so asking again and again only costs turns.
local STATUS_PAUSE_S = 60

-- Why a workflow was asked to stop.
local STOPPED_BY_AGENT = "mag-terminate"
local STOPPED_BY_PERSON = "user-tui-termination"
local STOPPED_WITH_ALL = "interrupt-all"
local CALL_CANCELLED = "dispatch-canceled"
local REQUEST_FAILED = "request-failed"

-- The kinds of node that talk to a model, and so get a system prompt.
local MODEL_NODES = {
  ["nefor.factory.llm"] = true, ["nefor.factory.structured-output"] = true,
  ["nefor.factory.model-turn"] = true, ["nefor.factory.model-prompt"] = true,
  ["nefor.factory.structured-turn"] = true, ["nefor.factory.structured-prompt"] = true,
}

local function contains(list, value)
  for _, item in ipairs(list) do if item == value then return true end end
  return false
end

-- What a workflow returned, as text for a model.
local function answer_text(result)
  if type(result) ~= "table" then return nil end
  local semantic = result.semantic_type
  if type(semantic) == "table" and semantic.name == "nefor.contracts.TextAnswer"
      and type(result.value) == "string" then
    return result.value
  end
  if type(result.text) == "string" and result.text ~= "" then return result.text end
  return (nefor.json.encode(result))
end

-- === Settings ===

local function invalid(message)
  return nil, { code = "invalid_lead_workflow_config", message = "lead-workflow: " .. message }
end

local function is_list_of_strings(value)
  if type(value) ~= "table" then return false end
  local count = 0
  for _ in pairs(value) do count = count + 1 end
  for i = 1, count do
    if type(value[i]) ~= "string" or value[i] == "" then return false end
  end
  return true
end

local function check(opts)
  if type(opts) ~= "table" then return invalid("options must be a table") end
  for _, name in ipairs { "current_session_id", "resolve_model_snapshot", "decide_capability" } do
    if type(opts[name]) ~= "function" then return invalid(name .. " must be a function") end
  end
  if type(opts.tool_gate) ~= "string" or opts.tool_gate == "" then
    return invalid("tool_gate must be a non-empty string")
  end
  if type(opts.agentic_loop) ~= "table" then return invalid("agentic_loop must be an actor instance") end
  if opts.dependency_module_roots ~= nil and not is_list_of_strings(opts.dependency_module_roots) then
    return invalid("dependency_module_roots must be a dense list of non-empty strings")
  end
  if opts.compose_context ~= nil and type(opts.compose_context) ~= "function" then
    return invalid("compose_context must be a function")
  end
  if opts.agent_system ~= nil and (type(opts.agent_system) ~= "string" or opts.agent_system == "") then
    return invalid("agent_system must be a non-empty string")
  end
  return true
end

-- `opts`:
--
--   tool_gate                the gate's name.
--   agentic_loop             the actor of the lead. It says which of the person's
--                            requests is being worked on, waits for the workflows
--                            started for one, and gives the lead their results.
--   current_session_id       () -> the open session's id.
--   sessions_root            where the agents' MAG folders are.
--   dependency_module_roots  folders of the MAG libraries every program can import.
--   project_build            how MAG caches compiled programs; without it, not at all.
--   resolve_model_snapshot   () -> the provider and model a workflow's agents run with.
--   decide_capability        (capability, policy, args) -> `safe`, or `unsure` or
--                            `denied` and why: what running a command or making a
--                            worktree means to this config.
--   agent_system             the prompt every agent of a workflow starts with.
--   compose_context          (prompt, opts) -> that agent's whole prompt.
local function new(opts)
  local ok, problem = check(opts)
  if not ok then return nil, problem end
  local project_build
  project_build, problem = mag.project_build_options(opts.project_build)
  if problem then return invalid(problem.message) end
  local folders
  folders, problem = mag.new { sessions_root = opts.sessions_root }
  if problem then return invalid(problem.message) end

  local loop, session_id, tool_gate = opts.agentic_loop, opts.current_session_id, opts.tool_gate
  local module_roots = { table.unpack(opts.dependency_module_roots or {}) }

  local registry = Registry.new(KEPT_RUNS)
  local saved = SavedRuns.new(KEPT_RUNS)
  local compiling = {} -- `{ call, caller, finish, stop_judging }` by the id of the request to MAG
  local asked_at = {}  -- when mag-status last answered, by who asked about what
  local mag_is_gone = false

  local source -- the tools, defined below

  local function publish(target, body) envelope.emit_as(SOURCE, target, body) end
  local function show(body) envelope.emit_as("engine", "nefor-tui", body) end
  local function after(seconds, callback) nefor.process.after(seconds * 1000, callback) end

  -- A reply that can't be encoded, such as one quoting a file that isn't UTF-8,
  -- must still end the call: an agent waits for it.
  local function reply(body)
    if envelope.checked_emit_as(SOURCE, nil, body) then return end
    if envelope.checked_emit_as(SOURCE, nil, tool_protocol.result { id = body.id, error_code = "output_rejected",
      error = "lead-workflow: response could not be published; prior effects are unknown" }) then return end
    loop.capability_lost(SOURCE, "Lead-workflow response authority unavailable; accepted effects are unknown")
  end

  -- === Who calls, and its folder ===

  -- MAG stamps the call of an agent with its workflow and its node. The lead's
  -- own program is `lead`; an agent of a workflow is a `subagent`. A call without
  -- a stamp is the config's own.
  local function caller_of(request)
    if request.invocation == nil then
      if not session_id() then return nil, "no active session" end
      return { principal = "config", request_ids = {} }
    end
    local stamp, reason = chat_emitter.validate_invocation(request.invocation)
    if not stamp then return nil, "invalid invocation provenance: " .. reason end
    local caller = { principal = stamp.principal, run_id = stamp.run_id, actor_id = stamp.actor_id,
      call_id = stamp.capability_id, conversation_id = stamp.conversation_id }
    if caller.principal == "lead" then
      caller.request_ids = loop.current_request_ids()
    else
      local run = registry:get(caller.run_id)
      caller.request_ids = run and run.request_ids or {}
      -- Its graph has an input for the result of a workflow that isn't quick.
      caller.takes_later_result = request.invocation.deferred_reply == true
    end
    return caller
  end

  -- An agent's folder is named by its workflow and the node it is part of, as the
  -- sidebar shows them.
  local function node_folder(run, actor_id)
    local path = run_projection.enclosing_path(run, actor_id)
    if not path then return nil, "actor " .. actor_id .. " has no workflow node in run " .. run.run_id end
    return folders.node_workspace(session_id(), run.run_id, path)
  end

  -- The lead's program gets a new run id each time the session is opened, and
  -- its files must still be there, so its folder has a name of its own.
  local function folder_of(caller)
    if caller.principal ~= "subagent" then return folders.lead_workspace(session_id()) end
    local run = registry:get(caller.run_id)
    if not run then return nil, "the calling node's run is not known: " .. caller.run_id end
    return node_folder(run, caller.actor_id)
  end

  -- The caller and its folder, or nil once the call has ended with an error.
  local function place_of(call)
    local caller, reason = caller_of(call.request)
    if not caller then return call.err(call.name .. ": " .. reason) end
    local folder
    folder, reason = folder_of(caller)
    if not folder then return call.err(call.name .. ": workspace unavailable: " .. reason) end
    return caller, folder
  end

  -- A folder is made by the first write to it, so one that isn't there is only a
  -- file that isn't there.
  local function check_file(folder, file)
    local found, reason = folders.require_file(folder, file)
    if not found then return nil, reason end
    return folders.ensure_project(folder)
  end

  -- === Writing and compiling ===

  local function write(args, call)
    local caller, folder = place_of(call)
    if not caller then return end
    local receipt, reason = folders.write_file(folder, args.file, args.new_string, args.old_string)
    if not receipt then return call.err("mag-write-file: " .. reason) end
    if receipt.operation == "overwritten" then
      receipt.message = "Overwrote the entire file with the provided content."
    end
    call.ok(receipt)
  end

  -- `finish(program, reply)` is called when it compiled. If it didn't, the call
  -- ends with what the compiler says.
  local function compile(call, caller, folder, finish)
    call.load_id = "mag-load-" .. envelope.uuid_lite()
    compiling[call.load_id] = { call = call, caller = caller, finish = finish }
    local roots = { table.unpack(module_roots) }
    roots[#roots + 1] = folder
    publish("mag", mag.compile_request(call.load_id, folder, call.args.file, roots, project_build))
  end

  local function compiled(body)
    local request = compiling[body.in_reply_to]
    if not request then return end
    local program, reason = mag.decode_artifact(body.artifact)
    if program then return request.finish(program, body) end
    compiling[body.in_reply_to] = nil
    request.call.err(request.call.name .. ": " .. reason)
  end

  local function compile_failed(body)
    local request = compiling[body.in_reply_to]
    if not request then return end
    compiling[body.in_reply_to] = nil
    nefor.log.error("lead-workflow: MAG compilation failed", { message = tostring(body.message) })
    request.call.err("compilation failed:\n" .. tostring(body.message))
  end

  -- Nobody waits for it any more. MAG's answer will find nothing.
  local function forget_compile(load_id)
    local request = compiling[load_id]
    if not request then return end
    compiling[load_id] = nil
    if request.stop_judging then request.stop_judging() end
  end

  local function preview(args, call)
    local caller, folder = place_of(call)
    if not caller then return end
    local found, reason = check_file(folder, args.file)
    if not found then return call.err("mag-preview: " .. reason) end
    compile(call, caller, folder, function(program)
      compiling[call.load_id] = nil
      call.ok { workflow_tree = mag.workflow_tree(program.modification.nodes) }
    end)
  end

  -- === May it start? ===

  -- The agent a workflow is started by. The workflow may do no more than that
  -- agent may, so without one there is nothing to measure it against.
  local function creator_of(request)
    if request.invocation == nil then
      return nil, "only an agent can start a workflow, and this call has no `invocation` that names one"
    end
    local stamp, reason = chat_emitter.validate_gate_invocation(request, session_id())
    if not stamp then return nil, reason end
    if request.approval_policy ~= stamp.creator_policy then
      return nil, "gate policy contradicts the creator's declaration"
    end
    return stamp
  end

  local function same_creator(a, b)
    return a.creator_policy == b.creator_policy and a.run_id == b.run_id and a.actor_id == b.actor_id
      and a.capability_id == b.capability_id
  end

  -- The file stays when the workflow is then refused, so that it can be fixed and
  -- tried again.
  local function prepare_apply(args, call)
    local creator, reason = creator_of(call.request)
    if not creator then return call.err("mag-apply: " .. reason) end
    local caller, folder = place_of(call)
    if not caller then return end
    local ready
    if args.content ~= nil then
      ready, reason = folders.write_file(folder, args.file, args.content)
    else
      ready, reason = check_file(folder, args.file)
    end
    if not ready then return call.err("mag-apply: " .. reason) end
    call.creator, call.caller, call.folder = creator, caller, folder
  end

  local function judge_apply(_, call)
    compile(call, call.caller, call.folder, function(program, reply_body)
      local function judged(result, reason)
        compiling[call.load_id] = nil
        if result == nil then return call.err("mag-apply: " .. reason) end
        call.judged = { program = program, artifact = reply_body.artifact, hash = reply_body.hash, file = call.args.file }
        call.decided(result, reason)
      end
      local request = compiling[call.load_id]
      request.stop_judging = review.judge(call.creator.creator_policy, program, reply_body.factory_approvals,
        opts.decide_capability, judged)
    end)
    return tool.deferred
  end

  -- === Starting it ===

  local function knows_mag(params)
    for _, name in ipairs(type(params.tools) == "table" and params.tools or {}) do
      if source.get(name) then return true end
    end
    return false
  end

  -- The prompt of each agent in `program`, by the address of its node. An agent
  -- is taught MAG only if it has one of the tools of this file, and then it is
  -- told where its folder is. One that a template makes has no place in the tree
  -- yet, so it is told under which folder its own will be.
  local function agent_prompts(program, run)
    if not opts.agent_system then return nil end
    local prompts = {}
    for _, node in ipairs(mag.actor_inventory(program)) do
      if MODEL_NODES[node.actor.factory] then
        local params, prompt, context = node.actor.params, opts.agent_system, { mag_context = false }
        if type(params.system) == "string" and params.system:match("%S") then
          prompt = prompt .. "\n\n---\n\n" .. params.system
        end
        if knows_mag(params) and node.kind == "initial" then
          context = { workspace = node_folder(run, node.actor.id) }
        elseif knows_mag(params) then
          context = { workspace_parent = folders.run_dir(session_id(), run.run_id) }
        end
        prompts[node.address] = { system = opts.compose_context and opts.compose_context(prompt, context) or prompt }
      end
    end
    return next(prompts) and prompts or nil
  end

  local function current_model()
    local snapshot, reason = opts.resolve_model_snapshot()
    if reason then return nil, "model snapshot resolver failed: " .. reason end
    snapshot, reason = model_snapshot.copy(snapshot)
    return snapshot, reason and ("invalid model snapshot: " .. reason)
  end

  local function receipt(run, hash)
    return { status = "executing", run_id = run.run_id, run_name = run.run_name, hash = hash,
      engine = "mag-kernel", workflow_tree = mag.workflow_tree(run.logical_nodes),
      message = "Program submitted to the MAG actor kernel. This acknowledgment is not "
        .. "completion; stop this turn and wait for the normal owner-scoped completion "
        .. "notification. Do not call mag-status merely to wait. Synchronously terminal "
        .. "sibling findings remain usable. Compose dependent work into one MAG graph or bounded "
        .. "operation when it must continue within one workflow." }
  end

  local refused -- MAG would not start it; below, with the other ways a workflow ends

  local function start(call, judged)
    local model, reason = current_model()
    if not model then return call.err("mag apply: " .. reason) end
    local caller, file, program = call.caller, judged.file, judged.program
    local run = registry:add({
      run_id = "mag-run-" .. envelope.uuid_lite(),
      run_name = utf8_prefix.take(file:gsub("%.mag$", ""):gsub("/", "-"), 20),
      invocation_label = file,
      caller = caller, request_ids = caller.request_ids,
      logical_nodes = program.modification.nodes,
      call = call,     -- waits for a quick end
      stop_calls = {}, -- asked it to stop, and wait until it has
    }, program.modification.actors)
    call.run = run
    loop.acquire_request_obligation(run.request_ids, "run:" .. run.run_id, session_id())

    local sent, unsent = envelope.checked_emit_as(SOURCE, "mag", graph.execute {
      id = run.run_id, run_id = run.run_id, run_name = run.run_name, session_id = session_id(),
      parent_run_id = caller.run_id, conversation_id = caller.conversation_id,
      principal = "subagent", invocation_kind = "apply", invocation_label = file,
      artifact = judged.artifact, model_snapshot = model, params_overlay = agent_prompts(program, run),
    })
    if not sent then return refused(run, "Execute not published: " .. tostring(unsent)) end
    local started = receipt(run, judged.hash)
    after(QUICK_S, function()
      if call.settled() then return end
      run.has_receipt = true
      call.ok(started, { completion_delivery = "async" })
    end)
  end

  -- Starts what was judged, whatever is in the file by now, or whatever arguments
  -- the person approved the call with.
  local function apply(_, call)
    local judged = call.judged
    if not judged then return call.err("mag-apply: this call was not approved by the tool gate") end
    if mag_is_gone then
      return call.err("mag-apply: MAG execution authority was lost after this call was prepared; "
        .. "the workflow was not started")
    end
    local creator, reason = creator_of(call.request)
    if not creator or not same_creator(creator, call.creator) then
      return call.err("mag-apply: " .. (reason or "creator changed since assessment"))
    end
    if judged.program.kind ~= "program" then return call.err("mag apply: requires a program envelope") end
    start(call, judged)
  end

  -- === How it ends ===
  --
  -- However a workflow ends, `finish` is the one place where everyone who is owed
  -- something for it gets it, once: a call that still waits, or else the agent that
  -- started it; and the person's request it was started for. It is given an ending:
  --
  --   output       for a mag-apply call that waits, when it completed
  --   failure      for the same call, when it didn't
  --   not_stopped  for a mag-terminate call that waits, unless it was `killed`
  --   error, code  why it didn't complete; `explained`, if the agent is told more
  --   text, tree   what it returned, and what its nodes did

  local function release_request(run)
    loop.settle_request_obligation(run.request_ids, "run:" .. run.run_id)
  end

  -- The request can't end as a success any more, unless the agent stopped the
  -- workflow itself and carries on.
  local function note_failure(run, ending)
    if ending.killed and run.stopped_for == STOPPED_BY_AGENT then return end
    loop.record_request_outcome(run.request_ids, ending.killed and "interrupted" or "error",
      { code = ending.code, message = ending.error, run_id = run.run_id })
  end

  -- Answers the calls that wait for the end, and says whether there was one.
  local function answer_waiting_calls(run, ending)
    local answered = not run.call.settled()
    if ending.output then
      run.call.ok(ending.output, { completion_delivery = "sync" })
    else
      run.call.err(ending.failure.error, ending.failure)
    end
    for _, call in ipairs(run.stop_calls) do
      answered = answered or not call.settled()
      if ending.killed then
        call.ok { canceled = true, run_id = run.run_id, invocation_label = run.invocation_label,
          status = "killed", workflow_tree = ending.tree, notice = "canonical termination confirmed" }
      else
        call.err(ending.not_stopped)
      end
    end
    return answered
  end

  -- A model reads at most so much at once. A longer result is written to a file,
  -- whole, and what the model reads names it.
  local function long_result_file(run, text)
    if not text or not output_file.should_dump(text) then return nil end
    local _, path, reason = output_file.dump(session_id(), run.run_id, text)
    if not path then
      nefor.log.warn("lead-workflow: could not write the full workflow result", { run_id = run.run_id, error = reason })
    end
    return path
  end

  -- How it ended, as `mag_result_text` words it for the agent that started it.
  local function message_of(run, ending)
    return { run_id = run.run_id, run_name = run.run_name, status = ending.error and "failed" or "success",
      output = ending.text, error = ending.explained or ending.error }
  end

  local function tell_lead(run, ending)
    -- The person stopped it, and a result would only set the lead to work again.
    if ending.error and run.stopped_for == STOPPED_BY_PERSON then
      for _, id in ipairs(run.request_ids) do loop.interrupt_request(id) end
      return
    end
    local message = message_of(run, ending)
    message.workflow_tree, message.request_ids = ending.tree, run.request_ids
    local path = long_result_file(run, message.output)
    if path then
      local before, _, rest = result_text.deferred_parts(message)
      local room = model_context.ITEM_LIMIT - #before - #rest
      if room > 0 then
        message.output = model_context.render_tool_text_at_budget({ value = message.output, output_path = path }, room)
      end
    end
    loop.relay_run_completion(message)
  end

  -- The worker that started it can't be told. If the worker was stopped on
  -- purpose, nobody misses the result.
  local function undeliverable(run, message)
    local worker = registry:get(run.caller.run_id)
    if worker and worker.stopped_for and worker.stopped_for ~= REQUEST_FAILED then return end
    loop.record_request_outcome(run.request_ids, "error",
      { code = "completion_undeliverable", message = message, run_id = run.run_id })
    release_request(run) -- first, so that the request's end isn't held up by the notice
    show(chat_protocol.error_appended { title = "Detached result undeliverable", message = message, non_terminal = true })
  end

  local OWNER_GONE = "detached result owner is no longer resumable"

  -- A worker counts the workflows it has a receipt for and waits for each, so it is
  -- told how each ended, whoever stopped it. The result enters its graph through
  -- the input that its call named.
  local function tell_worker(run, ending, answered)
    local worker = registry.open[run.caller.run_id]
    if not run.caller.takes_later_result then
      if not answered then undeliverable(run, OWNER_GONE) end
    elseif not run.has_receipt then
      return -- its call was answered, or cancelled
    elseif worker and not worker.stopped_for then
      local before, text, rest = result_text.deferred_parts(message_of(run, ending))
      local path = long_result_file(run, ending.text)
      run.reply_id = run.caller.call_id
      publish("mag", graph.deferred_reply { id = run.reply_id, value = { before = before, text = text, after = rest,
        output_path = { present = path ~= nil, value = path or "" } } })
    elseif not worker and not run.stopped_for then
      undeliverable(run, OWNER_GONE)
    end
  end

  local function finish(run, ending)
    if ending.error then note_failure(run, ending) end
    local answered = answer_waiting_calls(run, ending)
    if run.caller.principal == "subagent" then
      tell_worker(run, ending, answered)
    elseif not answered then
      show(chat_protocol.graph_result_appended { run_id = run.run_id, run_name = run.run_name,
        status = ending.error and "failed" or "success", error = ending.error, duration_ms = ending.duration_ms,
        invocation_label = run.invocation_label, invocation_kind = "apply", nodes = Registry.node_summaries(run) })
      tell_lead(run, ending)
    end
    release_request(run)
  end

  local function failure_reply(run, code, reason, fields)
    fields.error, fields.error_code = "MAG run[" .. code .. "]: " .. reason, code
    fields.run_id, fields.run_name, fields.invocation_label = run.run_id, run.run_name, run.invocation_label
    fields.completion_delivery = "sync"
    return fields
  end

  local function wrong_end(run, status)
    return "mag-terminate: incompatible canonical terminal status for " .. run.run_id .. ": " .. status
  end

  local function completed(run, body)
    registry:close(run, "completed")
    local tree = registry:final_tree(run, "done")
    local output = {}
    for key, value in pairs(body) do output[key] = value end
    output.kind, output.in_reply_to = nil, nil
    output.run_name, output.invocation_label, output.workflow_tree = run.run_name, run.invocation_label, tree
    finish(run, { output = output, not_stopped = wrong_end(run, "completed"),
      text = answer_text(body.result), tree = tree, duration_ms = body.duration_ms })
  end

  -- It failed, or was interrupted, which MAG reports as a failure too.
  local function failed(run, body)
    local reason = tostring(body.error or "mag run failed")
    registry:close(run, "failed", reason)
    local tree = registry:final_tree(run, "error")
    finish(run, { error = reason, code = "mag_run_failed", not_stopped = wrong_end(run, "failed"),
      failure = failure_reply(run, "run_failed", reason .. "\nWorkflow:\n" .. tree,
        { status = "failed", terminal = body }),
      tree = tree, duration_ms = body.duration_ms })
  end

  local function killed(run, body)
    registry:close(run, "failed", "run killed")
    local tree = registry:final_tree(run, "killed")
    finish(run, { error = "run killed", code = "interrupted", killed = true,
      failure = failure_reply(run, "run_killed", "run was killed\nWorkflow:\n" .. tree,
        { status = "killed", terminal = body }),
      tree = tree, duration_ms = body.duration_ms })
  end

  -- MAG would not start it, maybe after someone had asked it to stop. Its nodes
  -- never ran, so there is no tree.
  refused = function(run, reason)
    registry:close(run, "rejected", reason)
    finish(run, { error = reason, explained = "Execute rejected before starting: " .. reason,
      code = "execute_rejected", not_stopped = reason,
      failure = failure_reply(run, "run_rejected", reason, { status = "rejected" }) })
  end

  local endings = { completed = completed, failed = failed, killed = killed }

  -- MAG is gone, and every workflow with it; what they had done by then is
  -- unknown. The lead was one of its programs too, so only calls are left to answer.
  local function mag_lost(reason)
    if mag_is_gone then return end
    mag_is_gone = true
    loop.mag_authority_lost { code = "mag_authority_lost", authority = "mag", outcome = "unknown", message = reason }
    for load_id, request in pairs(compiling) do
      forget_compile(load_id)
      request.call.err("mag: authority lost: " .. reason)
    end
    for _, run in ipairs(registry:open_runs()) do
      registry:close(run, "unknown", reason)
      run.call.err("mag: authority lost: " .. reason)
      for _, call in ipairs(run.stop_calls) do
        call.err("mag-terminate: MAG authority was lost before terminal confirmation")
      end
    end
  end

  -- === Stopping ===

  -- MAG ends a killed workflow as `killed` and an interrupted one as `failed`.
  local function kill(run, reason)
    registry:stopping(run, reason)
    publish("mag", graph.kill_run { run_id = run.run_id })
  end

  local function interrupt(run, reason)
    registry:stopping(run, reason)
    publish("mag", graph.interrupt_run { run_id = run.run_id, terminate = true })
  end

  local function interrupt_all()
    for _, run in ipairs(registry:open_runs()) do interrupt(run, STOPPED_WITH_ALL) end
  end

  -- The request has failed, so nothing more is done for it.
  local function cancel_request(request_id)
    for load_id, request in pairs(compiling) do
      if contains(request.caller.request_ids, request_id) then forget_compile(load_id) end
    end
    for _, run in ipairs(registry:open_runs()) do
      if contains(run.request_ids, request_id) then interrupt(run, REQUEST_FAILED) end
    end
  end

  -- Answered when the workflow has really ended.
  local function terminate(args, call)
    local run_id = args.run_id
    if run_id == "" then return call.err("mag-terminate: run_id must not be empty") end
    local caller, reason = caller_of(call.request)
    if not caller then
      return call.ok { canceled = false, run_id = run_id, status = "run_control_invalid_provenance", notice = reason }
    end
    local run, no = registry:find(run_id, caller)
    if not run or not registry.open[run_id] then
      return call.ok { canceled = false, run_id = run_id, invocation_label = run and run.invocation_label,
        status = no and no.code or "not_active", notice = no and no.message or "graph run is already terminal" }
    end
    run.stop_calls[#run.stop_calls + 1] = call
    if not run.stopped_for then kill(run, STOPPED_BY_AGENT) end
    after(STOP_S, function()
      call.err("mag-terminate: timed out awaiting canonical terminal confirmation for " .. run_id)
    end)
  end

  -- === Saying how they are doing ===

  local function asked_too_soon(caller, about)
    about = table.concat({ caller.run_id or "", caller.actor_id or "", about }, "/")
    local now = os.time()
    for other, at in pairs(asked_at) do
      if now - at >= STATUS_PAUSE_S then asked_at[other] = nil end
    end
    if asked_at[about] then return true end
    asked_at[about] = now
    return false
  end

  local function status(args, call)
    local caller, reason = caller_of(call.request)
    if not caller then return call.err("mag-status: " .. reason) end
    local run_id = args.run_id ~= "" and args.run_id or nil
    local run, no
    if run_id then run, no = registry:find(run_id, caller) end
    if no and no.denied then
      return call.ok { active = false, run_id = run_id, status = no.code, error_code = no.code, notice = no.message }
    end
    local about = run_id and "run_id " .. run_id or "all runs"
    if asked_too_soon(caller, about) then
      return call.err("mag-status blocked for " .. about .. ": you called it less than " .. STATUS_PAUSE_S .. "s ago. "
        .. "Graph results arrive automatically — do not poll. "
        .. "Stop calling mag-status and wait for the result to arrive, or address the user.")
    end

    local earlier = caller.principal == "lead" and saved.recent(#registry.ended) or {}
    if not run_id then
      local open, ended = registry:reachable(caller)
      return call.ok { active = open, recent = table.move(ended, 1, #ended, #earlier + 1, earlier) }
    end
    if run then
      return call.ok { active = registry.open[run_id] ~= nil, run_id = run_id,
        invocation_label = run.invocation_label, run = Registry.summary(run) }
    end
    for _, summary in ipairs(earlier) do
      if summary.run_id == run_id then return call.ok { active = false, run_id = run_id, run = summary } end
    end
    call.ok { active = false, run_id = run_id, status = no.code, error_code = no.code, notice = no.message }
  end

  source = tool.source { name = SOURCE, emit = reply, tools = tools({
    status = status, terminate = terminate, write = write, preview = preview,
    prepare = prepare_apply, judge = judge_apply, apply = apply,
  }, { quick = QUICK_S, stop = STOP_S }) }

  -- === Messages, by who sends them ===

  -- About a workflow of ours that hasn't ended. The lead's program, and what
  -- others start, run in the same MAG.
  local function about_run(handle)
    return function(body)
      local run = registry.open[body.run_id]
      if not run then return end
      run.mag_time = body.at_ms or run.mag_time
      handle(run, body)
    end
  end

  local function node_change(change)
    return about_run(function(run, body) registry:node_changed(run, change, body) end)
  end

  local from_mag = {
    [graph.loaded.kind] = compiled,
    [graph.error.kind] = function(body)
      local run = registry.open[body.in_reply_to]
      if not run then return compile_failed(body) end
      refused(run, tostring(body.message or "MAG rejected the run before it started"))
    end,
    [graph.run_started.kind] = about_run(function(run) registry:mark_running(run) end),
    [graph.nodes_declared.kind] = about_run(function(run, body) registry:add_declared(run, body.nodes) end),
    [graph.actor_spawned.kind] = node_change("spawned"),
    [graph.actor_busy.kind] = node_change("busy"),
    [graph.actor_idle.kind] = node_change("idle"),
    [graph.actor_killed.kind] = node_change("killed"),
    [graph.run_result.kind] = about_run(function(run, body)
      local ending = endings[body.status]
      if ending then ending(run, body) end
    end),
    -- The worker ended while the result was on its way there.
    [graph.deferred_reply_received.kind] = function(body)
      for _, run in ipairs(registry.ended) do
        if body.id and run.reply_id == body.id and body.accepted == false then
          run.reply_id = nil
          return undeliverable(run, "Kernel rejected detached completion delivery")
        end
      end
    end,
  }

  local gate_hello = tool_gate .. ".hello"
  local from_gate = {
    [gate_hello] = function() source.advertise(tool_gate) end,
    [tool_protocol.addressed(SOURCE, tool_protocol.prepare).kind] = source.prepare,
    [tool_protocol.addressed(SOURCE, tool_protocol.invoke).kind] = source.invoke,
    [tool_protocol.addressed(SOURCE, tool_protocol.cancel).kind] = function(body)
      local call = source.cancel(body)
      if not call then return end
      forget_compile(call.load_id)
      if call.run then interrupt(call.run, CALL_CANCELLED) end
    end,
  }

  -- The person stopped `one` or `all`. For `one` the terminal asks MAG itself, and
  -- this only says who it was.
  local function stopped_by_person(body)
    if body.scope == "all" then
      for _, run in ipairs(registry:open_runs()) do kill(run, STOPPED_BY_PERSON) end
    elseif registry.open[body.run_id] then
      registry:stopping(registry.open[body.run_id], STOPPED_BY_PERSON)
    end
  end

  local from = {
    mag = from_mag,
    [tool_gate] = from_gate,
    ["nefor-tui"] = { [chat_protocol.workflows_terminate_requested.kind] = stopped_by_person },
    sessions = { [session_protocol.resume_ended.kind] = saved.rows_ended },
  }

  -- `before_attachment`: the row is older than this actor. A call in it was made
  -- when nobody was there to answer it, but the gate may have said hello already.
  local function receive_msg(entry, before_attachment)
    if entry.historical then
      if saved.reads(event.kind(entry)) then
        local row = event.decode(entry)
        if row then saved.read(row.decoded.from, row.body) end
      end
      return
    end
    if entry.target ~= nil then return end
    local message = event.decode(entry)
    if not message then return end
    local sender, kind = message.decoded.from, message.kind
    -- Stopping everything stops the workflows too, also when the lead has nothing to do.
    if kind == chat_protocol.interrupt_all.kind then return interrupt_all() end
    if before_attachment and sender == tool_gate and kind ~= gate_hello then return end
    local handle = from[sender] and from[sender][kind]
    if handle then handle(message.body) end
  end

  return {
    name = SOURCE,
    source = source,
    receive_msg = receive_msg,
    read_imported = true,
    -- MAG has stopped, or its pipe broke.
    on_process_observation = function(observation)
      if observation.peer == "mag" then
        mag_lost("MAG transport capability was lost; accepted outcomes are unknown")
      end
    end,
    reconcile_mag_authority_loss = mag_lost,
    interrupt_active_runs = interrupt_all,
    cancel_request = cancel_request,
    when_terminal_projection_ready = saved.when_ready,
    _internals = { registry = registry },
  }
end

return { new = new }
