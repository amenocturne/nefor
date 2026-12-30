-- The tools an agent uses to write, check, start and stop MAG workflows, and
-- what becomes of the workflows it starts.
--
--   mag-write-file   writes a MAG file in the agent's own folder
--   mag-inspect      asks about a library or a file without running a workflow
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
--   (runs it, asks the user, or refuses)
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
--   arrivals.lua          their outputs, when another workflow needs one

local arrivals = require("libs.lead-workflow.arrivals")
local counts = require("libs.lead-workflow.counts")
local chat_protocol = require("nefor.chat_protocol")
local graph = require("nefor.graph_protocol")
local lead = require("nefor.lead_protocol")
local session_protocol = require("nefor.session_protocol")
local tool_protocol = require("nefor.tool_protocol")
local unanswered = require("nefor.unanswered")
local invocations = require("libs.invocation")
local envelope = require("core.envelope")
local event = require("core.event")
local settings = require("core.settings")
local mag_folders = require("libs.mag-workspace")
local mag_program = require("libs.mag-workspace.program")
local model_snapshot = require("nefor.model_snapshot")
local output_file = require("libs.tool.output-dump")
local result_text = require("nefor.mag_result_text")
local review = require("libs.lead-workflow.review")
local Registry = require("libs.lead-workflow.run-registry")
local run_projection = require("nefor.mag_run_projection")
local SavedRuns = require("libs.lead-workflow.terminal-history")
local tool = require("libs.tool")
local tools = require("libs.lead-workflow.tools")

local SOURCE = "lead-workflow"

-- Why a workflow was asked to stop.
local STOPPED_BY_AGENT = "mag-terminate"
local STOPPED_BY_USER = "user-tui-termination"
local STOPPED_WITH_ALL = "interrupt-all"
local CALL_CANCELLED = "dispatch-canceled"

-- === Settings ===

local OPTIONS = {
  tool_gate = "string", current_session_id = "function", sessions_root = "string",
  visit_session = "function?",
  dependency_module_roots = "strings?", inputs = "table?", project_build = "table?",
  resolve_model_snapshot = "function", decide_capability = "function",
  max_result_bytes = "number", quick_workflow_ms = "number", status_pause_ms = "number",
}

-- `opts`:
--
--   tool_gate                the gate's name.
--   current_session_id       () -> the open session's id.
--   visit_session            (kind, ids, receive) -> true or nil and why reading the journal failed.
--                            For prior outputs, receive(from, body) gets matching events.
--   sessions_root            where the agents' MAG folders are.
--   dependency_module_roots  folders of the MAG libraries every program can import.
--   inputs                   what a program can ask of the config with `host_input`, by name.
--   project_build            { cache_dir, no_cache }: where MAG keeps the programs it compiled;
--                            without it, nowhere.
--   resolve_model_snapshot   (selection) -> the models a workflow's agents can use
--                            (nefor.model_snapshot).
--   decide_capability        (capability, policy, args) -> `safe`, or `unsure` or
--                            `denied` and why: what running a command means to this
--                            config.
--   max_result_bytes         how much of what a workflow returned its agent reads; a longer
--                            result goes to a file.
--   quick_workflow_ms        a workflow that ends within this time is the result of its
--                            mag-apply call: an extra model turn would take longer.
--   status_pause_ms          how long mag-status refuses the same question again: results
--                            come by themselves, so asking only costs turns.
local function new(opts)
  local problem = settings.problem(opts, OPTIONS)
  if problem then
    return nil, { code = "invalid_lead_workflow_config", message = "lead-workflow: " .. problem }
  end
  local folders = mag_folders.new { sessions_root = opts.sessions_root }
  local selection -- the model that the user has chosen
  local session_id, tool_gate = opts.current_session_id, opts.tool_gate
  local module_roots = { table.unpack(opts.dependency_module_roots or {}) }

  local registry = Registry.new()
  local saved = SavedRuns.new()
  local compiling = {} -- `{ call, caller, finish, stop_judging }` by the id of the request to MAG
  local asked_at = {}  -- when mag-status last answered, by who asked about what
  local mag_is_gone = false

  local source -- the tools, defined below

  local function publish(target, body) envelope.emit_as(SOURCE, target, body) end
  local function show(body) publish("nefor-tui", body) end

  -- === Who calls, and its folder ===

  -- MAG stamps the call of an agent with its workflow and its node. The lead's
  -- own program is `lead`; an agent of a workflow is a `subagent`.
  local function caller_of(request)
    local stamp, reason = invocations.validate(request.invocation)
    if not stamp then return nil, "invalid invocation provenance: " .. reason end
    return { principal = stamp.principal, run_id = stamp.run_id, actor_id = stamp.actor_id,
      call_id = stamp.capability_id, conversation_id = stamp.conversation_id,
      -- Its graph has an input for the result of a workflow that isn't quick.
      deferred_input = request.invocation.deferred_input }
  end

  -- An agent's folder is named by its workflow and the node it is part of, as the
  -- sidebar shows them. That of the lead has a name of its own.
  local function agent_folder(run_id, actor_id)
    if run_id == lead.RUN then return folders.lead_workspace(session_id()) end
    local run = registry:get(run_id)
    if not run then return nil, "the calling node's run is not known: " .. run_id end
    local path = run_projection.enclosing_path(run, actor_id)
    if not path then return nil, "actor " .. actor_id .. " has no workflow node in run " .. run_id end
    return folders.node_workspace(session_id(), run_id, path)
  end

  -- For others: a folder that is there. In it an agent can write whatever its policy is.
  local function made(folder, reason)
    if not folder then return nil, reason end
    return folders.make(folder)
  end

  -- The caller and its folder, or nil once the call has ended with an error.
  local function place_of(call)
    local caller, reason = caller_of(call.request)
    if not caller then return call.err(call.name .. ": " .. reason) end
    local folder
    folder, reason = agent_folder(caller.run_id, caller.actor_id)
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

  local function begin_compile(call, caller, folder, finish)
    call.load_id = "mag-load-" .. envelope.uuid_lite()
    compiling[call.load_id] = { call = call, caller = caller, finish = finish }
    local roots = { table.unpack(module_roots) }
    if folder then roots[#roots + 1] = folder end
    nefor.json.mark_array(roots)
    return roots
  end

  -- `finish(program, reply)` is called when it compiled. If it didn't, the call
  -- ends with what the compiler says.
  local function compile(call, caller, folder, finish)
    local roots = begin_compile(call, caller, folder, finish)
    publish("mag", mag_program.compile_request(call.load_id, folder, call.args.file,
      { module_roots = roots, inputs = opts.inputs, project_build = opts.project_build }))
  end

  local function output_problem(run_id, caller)
    local run, no = registry:find(run_id, caller)
    if run then
      if run.status == "completed" or run.status == "failed" then return end
      return "workflow " .. run_id .. " has no confirmed ending"
    end
    if caller.principal == "lead" then
      for _, summary in ipairs(saved.ended()) do
        if summary.run_id == run_id then return end
      end
    end
    assert(no, "missing run must have a refusal")
    return no.message
  end

  local function compiled(body)
    local request = compiling[body.in_reply_to]
    if not request then return end
    local function fail(reason)
      compiling[body.in_reply_to] = nil
      request.call.err(request.call.name .. ": " .. reason)
    end
    local _ <close> = unanswered.on_error(fail)
    local program, reason = mag_program.read(body.artifact)
    if not program then return fail(reason) end
    program.prior, reason = arrivals.bind(program.nodes, opts.visit_session, function(run_id)
      return output_problem(run_id, request.caller)
    end)
    if not program.prior then return fail(reason) end
    request.finish(program, body)
  end

  local function compile_failed(body)
    local request = compiling[body.in_reply_to]
    if not request then return end
    compiling[body.in_reply_to] = nil
    if request.call.name == "mag-inspect" then return request.call.err("mag-inspect: " .. body.message) end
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

  local function inspect(args, call)
    local caller, folder = place_of(call)
    if not caller then return end
    if args.query == "type" or args.query == "eval" then
      local name_problem = mag_folders.source_name_problem(args.target)
      if name_problem then return call.err("mag-inspect: argument `target` " .. name_problem) end
      local found, reason = folders.require_file(folder, args.target)
      if not found then return call.err("mag-inspect: " .. reason) end
    end
    local exists, reason = folders.exists(folder)
    if reason then return call.err("mag-inspect: " .. reason) end
    local roots = begin_compile(call, caller, exists and folder)
    local request = graph.inspect { id = call.load_id, query = args.query, target = args.target,
      inputs = opts.inputs, module_roots = roots }
    if not exists then
      request.scope = "libraries"
    elseif opts.project_build and nefor.fs.exists(folder .. "/mag.toml") then
      request.scope, request.project_root = "project", folder
    else
      request.scope, request.source_dir = "files", folder
    end
    publish("mag", request)
  end

  local function inspected(body)
    local request = compiling[body.in_reply_to]
    if not request then return end
    compiling[body.in_reply_to] = nil
    request.call.ok(body.answer)
  end

  local function preview(args, call)
    local caller, folder = place_of(call)
    if not caller then return end
    local found, reason = check_file(folder, args.file)
    if not found then return call.err("mag-preview: " .. reason) end
    compile(call, caller, folder, function(program, reply)
      compiling[call.load_id] = nil
      call.ok {
        workflow_tree = mag_program.tree_text(program),
        workflow_preview = reply.preview and table.concat(reply.preview, "\n"),
      }
    end)
  end

  -- === May it start? ===

  -- The agent a workflow is started by. The workflow may do no more than that
  -- agent may, so without one there is nothing to measure it against.
  local function creator_of(request)
    if request.invocation == nil then
      return nil, "only an agent can start a workflow, and this call has no `invocation` that names one"
    end
    local stamp, reason = invocations.validate_gate_call(request, session_id())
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

  local function current_model()
    local snapshot, reason = opts.resolve_model_snapshot(selection)
    if reason then return nil, "model snapshot resolver failed: " .. reason end
    snapshot, reason = model_snapshot.copy(snapshot)
    return snapshot, reason and ("invalid model snapshot: " .. reason)
  end

  local function receipt(run, hash, program)
    return { status = "executing", run_id = run.run_id, run_name = run.run_name, hash = hash,
      engine = "mag-kernel", workflow_tree = mag_program.tree_text(program),
      message = "Program submitted to the MAG actor kernel. This acknowledgment is not "
        .. "completion; stop this turn and wait for the normal owner-scoped completion "
        .. "notification. Do not call mag-status merely to wait. Synchronously terminal "
        .. "sibling findings remain usable. Compose dependent work into one MAG graph or bounded "
        .. "operation when it must continue within one workflow." }
  end

  local function start(call, judged)
    local model, reason = current_model()
    if not model then return call.err("mag apply: " .. reason) end
    local caller, file, program = call.caller, judged.file, judged.program
    local run = registry:add({
      run_id = "mag-run-" .. envelope.uuid_lite(),
      run_name = (file:gsub("%.mag$", ""):gsub("/", "-")),
      invocation_label = file,
      caller = caller,
      logical_nodes = program.tree,
      prior = program.prior,
      call = call,     -- waits for a quick end
      stop_calls = {}, -- asked it to stop, and wait until it has
    }, program.nodes)
    call.run = run
    publish(nil, lead.workflow_started { run_id = run.run_id, run_name = run.run_name,
      conversation_id = caller.conversation_id })

    publish("mag", graph.execute {
      id = run.run_id, run_id = run.run_id, run_name = run.run_name, session_id = session_id(),
      parent_run_id = caller.run_id, conversation_id = caller.conversation_id,
      principal = "subagent", invocation_label = file,
      artifact = judged.artifact, model_snapshot = model,
    })
    local started = receipt(run, judged.hash, program)
    function run.give_receipt()
      if call.settled() then return end
      run.has_receipt = true
      call.ok(started, { completion_delivery = "async" })
    end
    nefor.process.after(opts.quick_workflow_ms, run.give_receipt)
  end

  -- Starts what was judged, whatever is in the file by now, or whatever arguments
  -- the user approved the call with.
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
    -- A compiled program takes megabytes, and the call is kept as long as the workflow's record.
    call.judged = nil
    start(call, judged)
  end

  -- === How it ends ===
  --
  -- However a workflow ends, `finish` is the one place where everyone who is owed
  -- something for it gets it, once: the calls that still wait, and the agent that
  -- started it, if its call has a receipt. It is given an ending:
  --
  --   output       for a mag-apply call that waits, when it completed
  --   failure      for the same call, when it didn't
  --   not_stopped  for a mag-terminate call that waits, unless it was `killed`
  --   error        why it didn't complete; `explained`, if the agent is told more
  --   text, tree   what it returned, and what its nodes did

  local function answer_waiting_calls(run, ending)
    if ending.output then
      run.call.ok(ending.output, { completion_delivery = "sync" })
    else
      run.call.err(ending.failure.error, ending.failure)
    end
    for _, call in ipairs(run.stop_calls) do
      if ending.killed then
        call.ok { canceled = true, run_id = run.run_id, invocation_label = run.invocation_label,
          status = "killed", workflow_tree = ending.tree, notice = "canonical termination confirmed" }
      else
        call.err(ending.not_stopped)
      end
    end
  end

  -- A model reads at most so much at once. A longer result is written to a file,
  -- whole, and what the model reads names it.
  local function long_result_file(run, text)
    if not text or #text <= opts.max_result_bytes then return nil end
    local path, reason = output_file.save(session_id(), run.run_id, text)
    if not path then
      nefor.log.warn("lead-workflow: could not write the full workflow result", { run_id = run.run_id, error = reason })
    end
    return path
  end

  -- How it ended, for the agent that started it: what comes before the text that it
  -- returned, the text, and what comes after.
  local function told(run, ending)
    if run.stopped_for == STOPPED_BY_USER then return ("The user stopped the workflow %s."):format(run.run_name), "", "" end
    if run.stopped_for == STOPPED_BY_AGENT then return ("The workflow %s was stopped with mag-terminate."):format(run.run_name), "", "" end
    return result_text.deferred_parts { run_id = run.run_id, run_name = run.run_name,
      status = ending.error and "failed" or "success", output = ending.text, error = ending.explained or ending.error,
      workflow_tree = ending.tree }
  end

  -- The agent that started it can't be told. If that agent was stopped too, nobody
  -- misses the result.
  local function undeliverable(run, reason)
    local worker = registry:get(run.caller.run_id)
    if run.stopped_for or worker and worker.stopped_for then return end
    show(chat_protocol.error_appended { title = "The result of a workflow is lost",
      message = ("Nobody hears how %s ended: %s"):format(run.run_name, reason) })
  end

  -- The lead is there as long as nefor. An agent of a workflow can have ended.
  local function goes_on(caller)
    if caller.principal == "lead" then return true end
    local worker = registry.open[caller.run_id]
    return worker ~= nil and not worker.stopped_for
  end

  -- An agent counts the workflows it has a receipt for, so it is told how each ended,
  -- whoever stopped it (nodes/nudges.lua of the example agent). That enters its graph
  -- through the input that its call named.
  local function tell_agent(run, ending)
    local caller = run.caller
    if not goes_on(caller) then return undeliverable(run, "the agent that started it has ended") end
    if not caller.deferred_input then return undeliverable(run, "it was started by a step that isn't an agent") end
    local first_words, text, last_words = told(run, ending)
    local path = long_result_file(run, text)
    run.reply_id = caller.call_id
    publish("mag", graph.deferred_reply { id = run.reply_id, run_id = caller.run_id, node_id = caller.deferred_input,
      value = { run_id = run.run_id, stopped_by_user = run.stopped_for == STOPPED_BY_USER,
        before = first_words, text = text, after = last_words, output_path = { present = path ~= nil, value = path or "" } } })
  end

  -- The agent hears of the end before its mag-terminate call has a result. So both go to
  -- its model together.
  local function finish(run, ending)
    if run.has_receipt then
      tell_agent(run, ending)
      if run.caller.principal == "lead" and run.stopped_for ~= STOPPED_BY_AGENT then
        -- Here nobody but the user can have stopped it.
        local status = run.stopped_for and "stopped" or ending.error and "failed" or "success"
        show(chat_protocol.graph_result_appended { run_id = run.run_id, run_name = run.run_name,
          status = status, error = status == "failed" and ending.error or nil, duration_ms = ending.duration_ms,
          invocation_label = run.invocation_label, nodes = Registry.node_summaries(run) })
      end
    end
    answer_waiting_calls(run, ending)
    publish(nil, lead.workflow_ended { run_id = run.run_id, run_name = run.run_name,
      conversation_id = run.caller.conversation_id, stopped_by_user = run.stopped_for == STOPPED_BY_USER })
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
    local result, text = result_text.for_agent(body.result)
    local output = {}
    for key, value in pairs(body) do output[key] = value end
    output.result = result
    output.kind, output.in_reply_to = nil, nil
    output.run_name, output.invocation_label, output.workflow_tree = run.run_name, run.invocation_label, tree
    finish(run, { output = output, not_stopped = wrong_end(run, "completed"),
      text = text, tree = tree, duration_ms = body.duration_ms })
  end

  -- It failed, or was interrupted, which MAG reports as a failure too.
  local function failed(run, body)
    local reason = tostring(body.error or "mag run failed")
    registry:close(run, "failed", reason)
    local tree = registry:final_tree(run, "error")
    finish(run, { error = reason, not_stopped = wrong_end(run, "failed"),
      failure = failure_reply(run, "run_failed", reason .. "\nWorkflow:\n" .. tree,
        { status = "failed", terminal = body }),
      tree = tree, duration_ms = body.duration_ms })
  end

  local function killed(run, body)
    registry:close(run, "failed", "run killed")
    local tree = registry:final_tree(run, "killed")
    finish(run, { error = "run killed", killed = true,
      failure = failure_reply(run, "run_killed", "run was killed\nWorkflow:\n" .. tree,
        { status = "killed", terminal = body }),
      tree = tree, duration_ms = body.duration_ms })
  end

  -- MAG would not start it, maybe after someone had asked it to stop. Its nodes
  -- never ran, so there is no tree.
  local function refused(run, reason)
    registry:close(run, "rejected", reason)
    finish(run, { error = reason, explained = "Execute rejected before starting: " .. reason,
      not_stopped = reason,
      failure = failure_reply(run, "run_rejected", reason, { status = "rejected" }) })
  end

  local endings = { completed = completed, failed = failed, killed = killed }

  -- MAG is gone, and every workflow and agent with it; what they had done by then is
  -- unknown. Only calls are left to answer.
  local function mag_lost(reason)
    if mag_is_gone then return end
    mag_is_gone = true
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
  end

  -- === Saying how they are doing ===

  local function asked_too_soon(caller, about)
    about = table.concat({ caller.run_id, caller.actor_id, about }, "/")
    local now = os.time()
    for other, at in pairs(asked_at) do
      if (now - at) * 1000 >= opts.status_pause_ms then asked_at[other] = nil end
    end
    if asked_at[about] then return true end
    asked_at[about] = now
    return false
  end

  local function status(args, call)
    local caller, reason = caller_of(call.request)
    if not caller then return call.err("mag-status: " .. reason) end
    local run_id = args.run_id ~= "" and args.run_id or nil
    if args.outputs and not run_id then return call.err("mag-status: outputs requires run_id") end
    local run, no
    if run_id then run, no = registry:find(run_id, caller) end
    if no and no.denied then
      return call.ok { active = false, run_id = run_id, status = no.code, error_code = no.code, notice = no.message }
    end
    local about = run_id and "run_id " .. run_id or "all runs"
    if args.outputs then about = "outputs of " .. about end
    if asked_too_soon(caller, about) then
      return call.err("mag-status blocked for " .. about .. ": you called it less than "
        .. ("%g"):format(opts.status_pause_ms / 1000) .. "s ago. "
        .. "Graph results arrive automatically — do not poll. "
        .. "Stop calling mag-status and wait for the result to arrive, or address the user.")
    end

    if args.outputs then
      local refusal = output_problem(run_id, caller)
      if refusal then return call.err("mag-status: " .. refusal) end
      local list, why = arrivals.list(opts.visit_session, run_id)
      if not list then return call.err("mag-status: " .. why) end
      return call.ok { run_id = run_id, outputs = list }
    end
    local earlier = caller.principal == "lead" and saved.ended() or {}
    if not run_id then
      local open, ended = registry:reachable(caller)
      return call.ok { active = open, ended = table.move(ended, 1, #ended, #earlier + 1, earlier) }
    end
    if run then
      return call.ok { active = registry.open[run_id] ~= nil, run_id = run_id,
        invocation_label = run.invocation_label, run = Registry.summary(run) }
    end
    for _, summary in ipairs(earlier) do
      if summary.run_id == run_id then return call.ok { active = false, run_id = run_id, run = summary } end
    end
    assert(no, "missing run must have a refusal")
    call.ok { active = false, run_id = run_id, status = no.code, error_code = no.code, notice = no.message }
  end

  source = tool.source { name = SOURCE, tools = tools({
    status = status, terminate = terminate, write = write, inspect = inspect, preview = preview,
    prepare = prepare_apply, judge = judge_apply, apply = apply,
  }, opts.quick_workflow_ms) }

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
    [graph.inspected.kind] = inspected,
    [graph.error.kind] = function(body)
      local run = registry.open[body.in_reply_to]
      if not run then return compile_failed(body) end
      refused(run, tostring(body.message or "MAG rejected the run before it started"))
    end,
    [graph.run_started.kind] = about_run(function(run) registry:mark_running(run) end),
    [graph.nodes_declared.kind] = about_run(function(run, body)
      run.logical_nodes = run_projection.merge_declared(run.logical_nodes, body.nodes)
    end),
    [graph.actor_spawned.kind] = about_run(function(run, body) registry:add_actor(run, body) end),
    [graph.firing.kind] = about_run(function(run, body) counts.firing(run.nodes, body) end),
    [graph.arrival.kind] = about_run(function(run, body) counts.arrival(run.nodes, body) end),
    [graph.actor_busy.kind] = node_change("busy"),
    [graph.actor_idle.kind] = node_change("idle"),
    [graph.run_failed.kind] = node_change("failed"),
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
          return undeliverable(run, "the agent that started it has ended")
        end
      end
    end,
  }

  local gate_hello = tool_gate .. ".hello"
  local from_gate = {
    [gate_hello] = function() source.advertise(tool_gate) end,
    [tool_protocol.addressed(SOURCE, tool_protocol.prepare).kind] = source.prepare,
    [tool_protocol.addressed(SOURCE, tool_protocol.invoke).kind] = source.invoke,
    [tool_protocol.addressed(SOURCE, tool_protocol.receipt_requested).kind] = function(body)
      for _, run in ipairs(registry:open_runs()) do
        if run.call.id == body.id then return run.give_receipt() end
      end
    end,
    [tool_protocol.addressed(SOURCE, tool_protocol.cancel).kind] = function(body)
      local call = source.cancel(body)
      if not call then return end
      forget_compile(call.load_id)
      if call.run then interrupt(call.run, CALL_CANCELLED) end
    end,
  }

  -- The user stopped `one` or `all`. For `one` the terminal asks MAG itself, and
  -- this only says who it was.
  local function user_stopped(body)
    if body.scope == "all" then
      for _, run in ipairs(registry:open_runs()) do kill(run, STOPPED_BY_USER) end
    elseif registry.open[body.run_id] then
      registry:stopping(registry.open[body.run_id], STOPPED_BY_USER)
    end
  end

  local controls = {
    [session_protocol.session_start.kind] = saved.session_opened,
    [lead.model_in_use.kind] = function(body) selection = body end,
    [lead.mag_lost.kind] = function(body) mag_lost(body.message) end,
    [chat_protocol.interrupt_all.kind] = interrupt_all,
  }

  local from = {
    mag = from_mag,
    [tool_gate] = from_gate,
    ["nefor-tui"] = { [chat_protocol.workflows_terminate_requested.kind] = user_stopped },
  }

  local function read_old(rows)
    for _, entry in ipairs(rows) do
      if saved.reads(event.kind(entry)) then
        local row = event.decode(entry)
        if row then saved.read(row.decoded.from, row.body) end
      end
    end
  end

  local function receive_msg(entry)
    if entry.target ~= nil then return end
    local message = event.decode(entry)
    if not message then return end
    local sender, kind = message.decoded.from, message.kind
    if controls[kind] then return controls[kind](message.body) end
    local handle = from[sender] and from[sender][kind]
    if handle then handle(message.body) end
  end

  return {
    name = SOURCE,
    source = source,
    -- The folder of the agent that an actor of a workflow belongs to, or nil and why not.
    agent_folder = function(run_id, actor_id) return made(agent_folder(run_id, actor_id)) end,
    prior_value = function(run_id, previous, arrival_id)
      return registry.open[run_id].prior[previous][arrival_id].value
    end,
    -- The same for the agent that makes this call.
    caller_folder = function(request)
      local caller, reason = caller_of(request)
      if not caller then return nil, reason end
      return made(agent_folder(caller.run_id, caller.actor_id))
    end,
    receive_msg = receive_msg,
    read_old = read_old,
    when_terminal_projection_ready = saved.when_ready,
  }
end

return { new = new }
