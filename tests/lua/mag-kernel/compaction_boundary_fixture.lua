local boundary = require("factories.provider-boundary")
local copy = require("nefor.json_copy").copy
local Async = dofile(package.searchpath("kinds", package.path):match("^(.*)/") .. "/../../../../tests/lua/mag-kernel/async_compaction_fixture.lua")
local function eq(a, b) assert(a == b, tostring(a) .. " ~= " .. tostring(b)) end
local function last(out, kind)
  for i = #out, 1, -1 do if out[i].kind == kind then return out[i] end end
end
local function make(policy, tokens, capability, local_specs, full_turn, prompt_only)
  local out, log, facts = {}, {}, {}
  local view = { context = { history_length = 2 }, watermark = 4, history_id = { "h" },
    policy_state = { epoch_id = "e", notices = {} } }
  if tokens then view.latest_response_usage = { kind = "completed_response", total_tokens = tokens } end
  local operation, appends, binds, acknowledgments = nil, 0, 0, 0
  local sync = {
    barrier = function() return { watermark = view.watermark } end,
    prepare = function() return { kind = "Ready", regular_window = 100,
      capability = { kind = capability or "supported" } } end,
    read = function() log[#log + 1] = "read"; return copy(view) end,
    append_notice = function(args)
      appends = appends + 1; log[#log + 1] = "notice"
      assert(args.text:find("self_compact", 1, true))
      eq(args.expected_watermark, view.watermark)
      local n = { notice_id = "notice" .. appends, epoch_id = view.policy_state.epoch_id,
        provider = "p", model = "m", history_id = { "h" }, milestone_percent = args.notice_data.milestone_percent }
      view.policy_state.notices[n.notice_id] = n; view.policy_state.outstanding_notice = n
      view.watermark = view.watermark + 1
      return { kind = "Accepted", notice_id = n.notice_id, epoch_id = n.epoch_id, watermark = view.watermark }
    end,
    bind_notice = function(args)
      binds = binds + 1; log[#log + 1] = "bind"; eq(args.context_watermark, view.watermark)
      view.policy_state.notified_through = view.policy_state.outstanding_notice.milestone_percent
      return { kind = "Accepted" }
    end,
    acknowledge_notice = function(args)
      acknowledgments = acknowledgments + 1; log[#log + 1] = "ack"
      view.policy_state.delivered_notice_id = args.notice_id; view.policy_state.outstanding_notice = nil
      return { kind = "Accepted" }
    end,
    request_compaction = function(args, handle)
      assert(not operation); log[#log + 1] = "compact"
      args.request_id = handle.id
      operation = copy(args); view.pending_compaction = operation
      return { kind = "Accepted", request_id = args.request_id }
    end,
    cancel_compaction = function(args)
      eq(args.request_id, operation.request_id); log[#log + 1] = "cancel"
      view.pending_compaction = nil; return { kind = "Accepted" }
    end,
  }
  local transport = Async.new(sync)
  local facet = transport.facet
  local actor, err = boundary.construct("a", { tool_approval_policy = { constructor = "Default" },  provider = "p", model = "m", tools = {},
    tool_specs = local_specs, compaction_policy = policy },
    function(m) out[#out + 1] = m; log[#log + 1] = m.kind end, {
      conversation = { id = "c", turn_id = "t", emit = function(f)
        facts[#facts + 1] = f; log[#log + 1] = f.kind
        view.watermark = view.watermark + 1
        if f.kind == "message_completed" then view.context.history_length = view.context.history_length + 1 end
        if f.kind == "response_usage_recorded" then view.latest_response_usage = copy(f.latest_response_usage) end
      end }, compaction = facet, steerable = true, full_turn = full_turn, prompt_only = prompt_only,
      on_final = function(state, result) state:append({ role = "assistant", content = result.text or "" }); state:finish({ kind = "answer" }) end,
  })
  assert(actor, err)
  transport.wrap(actor)
  local function start()
    -- Full-turn and prompt-only models share the typed turn input.
    local message = (full_turn or prompt_only) and { value = { constructor = "Left", value = "go" } } or { text = "go" }
    actor.deliver({ messages = { { message = message } } })
  end
  local function reply(result)
    actor.deliver({ kind = "reply", ref = last(out, "capability.invoke").ref, result = result })
  end
  local function include()
    local m = last(out, "capability.invoke")
    actor.handle_observation({ binding = "conversation", value = { kind = "context_included",
      request_id = m.ref, notice_id = m.request.notice_id, epoch_id = m.request.epoch_id,
      context_watermark = view.watermark, history_id = { "h" } } })
  end
  local function commit(tokens_after)
    assert(operation)
    view.pending_compaction = nil; view.policy_state = { epoch_id = operation.request_id, notices = {} }
    view.latest_response_usage = tokens_after and { kind = "completed_response", total_tokens = tokens_after } or nil
    transport.settle(transport.pending_compact, { kind = "Ok", value = {
      status = "compacted", request_id = operation.request_id, epoch_id = operation.request_id } })
    transport.pump("request_compaction")
  end
  return { actor = actor, out = out, log = log, facts = facts, view = view, facet = facet, transport = transport,
    start = start, reply = reply, include = include, commit = commit,
    op = function() return operation end,
    notices = function() return appends, binds, acknowledgments end }
end
return make
