-- Reducer for the chat surface. Receives a message + current state,
-- returns (next_state, effects). Effects are NCP envelopes the engine
-- routes onto the bus. Pure update except for `tui.now_ms` reads and
-- `tui.scroll_*` / `tui.copy_to_clipboard` side-effect bindings.

local graph_protocol = require("nefor.graph_protocol")
local tool_protocol = require("nefor.tool_protocol")
local provider_protocol = require("nefor.provider_protocol")
local conversation_protocol = require("nefor.conversation_protocol")
local approval_protocol = require("nefor.approval_protocol")
local actor_protocol = require("nefor.actor_protocol")
local chat_protocol = require("nefor.chat_protocol")
local agentic_loop_protocol = require("nefor.agentic_loop_protocol")
local session_protocol = require("nefor.session_protocol")
local tui_lib = require("nefor-tui")
local W       = tui_lib.widget

local common        = require("libs.chat.common")
local chat_format = require("nefor.chat_format")
local preview_state = require("libs.chat.preview_state")
local inspector_results = require("libs.chat.inspector_results")
local run_panel    = require("libs.chat.run_panel")
local transcript   = require("libs.chat.transcript")
local conversation_projection = require("libs.chat.conversation_projection")
local popups       = require("libs.chat.popups")
local usage_view   = require("nefor.usage_view")
local context_usage = require("nefor.context_usage")
local Entry        = require("libs.chat.entry")
local log          = require("libs.chat.log")
local tool_display = require("nefor.tool_display")
local height_cache = require("libs.chat.height_cache")
local workflow_controls = require("libs.chat.workflow_controls")
local exit_controls = require("libs.chat.exit_controls")
local queued_input = require("libs.chat.queued_input")
local model_selection = require("libs.chat.model_selection")
local dispatch      = require("libs.chat.dispatch")
local mag_run_bindings = require("libs.mag-run-bindings")
local raw_selector = require("libs.chat.raw_selector")
local error_value  = require("nefor.error")

local shallow_merge = common.shallow_merge
local NIL_SENTINEL  = common.NIL_SENTINEL
local format_args   = chat_format.format_args

local M = {}
local run_bindings = mag_run_bindings.new()
local transition_sequence = 0

local function clear_session_usage(state, account_ids)
  local kept = {}
  for usage_id, value in pairs(state.usage or {}) do
    if account_ids[usage_id] then kept[usage_id] = value end
  end
  return kept
end

local function next_transition_id()
  transition_sequence = transition_sequence + 1
  return "chat-transition-" .. tostring(transition_sequence)
end



local function pop_next_popup(state_tbl)
  local queue = state_tbl.popup_queue
  if type(queue) == "table" and #queue > 0 then
    local next_popup = table.remove(queue, 1)
    if #queue == 0 then queue = NIL_SENTINEL end
    return { popup = next_popup, popup_queue = queue }
  end
  return { popup = NIL_SENTINEL }
end

local function is_permission_popup(popup)
  return type(popup) == "table" and popup.variant == "tool_permission"
end

local function enqueue_permission_popup(state, popup)
  if is_permission_popup(state.popup) then
    local queue = {}
    for _, queued in ipairs(state.popup_queue or {}) do queue[#queue + 1] = queued end
    queue[#queue + 1] = popup
    return shallow_merge(state, { popup_queue = queue })
  end
  return shallow_merge(state, { popup = popup })
end

-- Per-model context window sizes reported by the provider's model list.
-- Populated by chat.models.listed events; keyed by provider/model pair.
local model_context_windows = {}
local model_max_context_windows = {}
local model_reasoning_defaults = {}

local function model_key(provider, model)
  if type(provider) ~= "string" or provider == ""
      or type(model) ~= "string" or model == "" then
    return nil
  end
  return provider .. "\0" .. model
end

-- The prompt widget's `handle()` consumes a fixed set of kinds when a
-- completion is active (key.up/down/tab/escape) and on every value
-- change. Wrap it so the reducer can fold the state patch back into
-- chat.lua's flat state shape.
local function prompt_widget_opts(state)
  return {
    state       = {
      value          = state.input_value,
      completion     = state.completion,
      history_cursor = state.history_cursor,
    },
    on_change   = "input.changed",
    on_submit   = "input.submit",
    completions = state.command_completions or {},
    completion_context = state,
    history     = function() return state.prompt_history or {} end,
  }
end

local function fold_prompt_patch(state, patch)
  -- The widget's patch keys are { value, completion, history_cursor }
  -- inside `state.<patch>`; translate them into chat.lua's flat fields.
  local out = {}
  if patch.value          ~= nil then out.input_value    = patch.value          end
  if patch.completion     ~= nil then out.completion     = patch.completion     end
  if patch.history_cursor ~= nil then out.history_cursor = patch.history_cursor end
  return shallow_merge(state, out)
end

local function refresh_prompt_completion(state)
  if state.completion == nil then return state end
  local patch = W.prompt.refresh_completion(prompt_widget_opts(state), {
    value = state.input_value,
    completion = state.completion,
  })
  return fold_prompt_patch(state, patch or {})
end

-- Pure-update prune for stale panel runs + expired toasts.
local function prune_expired(state)
  local now = tui.now_ms()
  local pruned = run_panel.prune(state.runs or {}, now)
  if pruned ~= state.runs then
    state = shallow_merge(state, { runs = pruned })
    -- Captured agent streams and sidebar fold state follow the run
    -- lifecycle: buffers, scope bindings, and fold entries for pruned
    -- runs go with them.
    state = preview_state.prune(state, pruned)
    state = run_panel.prune_folds(state, pruned)
  end
  local toasts = state.toasts
  if toasts ~= nil and #toasts > 0 then
    local kept = {}
    for _, t in ipairs(toasts) do
      if not W.toast.is_expired(t, now) then kept[#kept + 1] = t end
    end
    if #kept ~= #toasts then
      state = shallow_merge(state, { toasts = kept })
    end
  end
  return state
end

-- ── dispatch handlers ─────────────────────────────────────────────────

-- Collapse the transcript's virtual-scroll bookkeeping back to the empty
-- state. Clearing `state.entries` alone leaves the scrollable pinned to the
-- previous session's extent — the geometry cache keeps the old total height,
-- the height cache keeps per-entry heights, and the scroll offset stays at
-- the old bottom — so an emptied transcript renders a long blank scrolled
-- region until new content forces a recompute. Every reset-shaped path
-- (cold reconstruction or private frontend replacement) calls this so the
-- viewport collapses immediately. Keyed "transcript" to match the chat
-- widget's scrollable key (chat/view.lua).
local function reset_transcript_scroll()
  height_cache.invalidate_all()
  if type(tui.virtual_scroll_invalidate) == "function" then
    tui.virtual_scroll_invalidate("transcript")
  end
  -- The last rendered tree can still be the concealed replay tree even
  -- after session_end clears resume_loading in state.
  if type(tui.scroll_to) == "function" and pcall(tui.scroll_position, "transcript") then
    tui.scroll_to("transcript", 0)
  end
end

local function close_and_flush_lead_unit(state)
  return transcript.flush_graph_results(transcript.close_lead_unit(state))
end

local function flush_before_transcript_replace(state)
  -- The old session owns these results. Materialize them before replacing the
  -- visible transcript so they can neither be discarded as pending state nor
  -- appear as if they belonged to the selected session's replay.
  return transcript.flush_graph_results(state)
end

local function begin_session_transition(state, operation, session_id)
  -- Do not replace the correlation slot before sessions accepts or rejects it.
  if not state.session_switch_supported or state.pending_session_transition ~= nil then return state, {} end
  local request_id = next_transition_id()
  return shallow_merge(state, {
    input_value = "",
    completion = NIL_SENTINEL,
    popup = NIL_SENTINEL,
    pending_session_transition = {
      request_id = request_id,
      operation = operation,
      session_id = session_id,
    },
  }), { { kind = "session_switch", session_id = session_id, request_id = request_id } }
end

local function request_session_resume(state, session_id)
  return begin_session_transition(state, "resume", session_id)
end

local function reset_for_frontend_replacement(state)
  state = flush_before_transcript_replace(state)
  if state.resume_loading == nil then reset_transcript_scroll() end
  run_bindings = mag_run_bindings.new()
  return shallow_merge(state, {
    entries = {},
    in_flight = NIL_SENTINEL,
    pending_graph_results = NIL_SENTINEL,
    conversation_id = NIL_SENTINEL,
    conversation_projection = conversation_projection.new(),
    instruction_notice_ids = {},
    completed_resume_id = NIL_SENTINEL,
    model_from_history = NIL_SENTINEL,
    model_selected_by_user = NIL_SENTINEL,
    pending_model_selection = NIL_SENTINEL,
    input_value = "",
    runs = {},
    sidebar_folds = {},
    node_previews = {},
    mag_arrivals = {}, mag_firings = {},
    capability_owners = {},
    scope_to_run = {},
    popup = NIL_SENTINEL,
    popup_queue = NIL_SENTINEL,
    completion = NIL_SENTINEL,
    stats = {},
    current_context_tokens = NIL_SENTINEL,
    pending = false,
    turn_started_at = NIL_SENTINEL,
    last_turn_duration_ms = NIL_SENTINEL,
    active_turn_id = NIL_SENTINEL,
    active_turn_entry_start = NIL_SENTINEL,
    pending_submission_ids = NIL_SENTINEL,
    pending_user_echo_id = NIL_SENTINEL,
    queued_entry_id = NIL_SENTINEL,
    raw_tool_id = NIL_SENTINEL,
    raw_selector = raw_selector.initial(),
    resume_loading = NIL_SENTINEL,
    replay_mode = NIL_SENTINEL,
    last_esc_ms = NIL_SENTINEL,
    escape_token = NIL_SENTINEL,
    escape_count = NIL_SENTINEL,
    history_cursor = NIL_SENTINEL,
    pending_rewind = NIL_SENTINEL,
    rewind_notice = NIL_SENTINEL,
  })
end

local function handle_input_changed(msg, state)
  local result = W.prompt.handle(prompt_widget_opts(state), msg)
  if result and result.state then
    return fold_prompt_patch(state, result.state), {}
  end
  return state, {}
end

local function exit_effects(state)
  return state, {
    { kind = "send_to", target = "engine",
      body = chat_protocol.interrupt_all {} },
    { kind = "exit" },
  }
end

local function handle_ctrl_c(_msg, state)
  local next_state, decisions = exit_controls.press(state, tui.now_ms())
  local effects = {}
  for _, decision in ipairs(decisions) do
    if decision.kind == "schedule_exit_timeout" then
      effects[#effects + 1] = {
        kind = "dispatch_after", delay_ms = decision.delay_ms,
        body = chat_protocol.exit_timeout { token = decision.token },
      }
    elseif decision.kind == "exit" then
      return exit_effects(next_state)
    end
  end
  return next_state, effects
end

local function handle_exit_timeout(msg, state)
  return exit_controls.timeout(state, msg.token), {}
end

local function handle_toggle_sidebar(_msg, state)
  local showing = not state.show_sidebar
  local patch = { show_sidebar = showing }
  -- Hiding a focused sidebar would strand key focus on an invisible
  -- pane; hand it back to the prompt.
  if not showing and state.focus == "sidebar" then
    patch.focus = "prompt"
  end
  return shallow_merge(state, patch), {}
end

-- Tab / Shift-Tab cycle key focus between the prompt and the sidebar.
-- Two panes ⇒ both keys toggle; the pair future-proofs for >2. The
-- completion popup wins Tab (existing prompt-widget navigation), and
-- any open popup owns the keyboard, so both cases leave focus alone.
local function handle_focus_cycle(msg, state)
  if state.completion ~= nil then
    local result = W.prompt.handle(prompt_widget_opts(state), msg)
    if result ~= nil then
      return fold_prompt_patch(state, result.state or {}), {}
    end
    return state, {}
  end
  if state.popup ~= nil then return state, {} end
  if state.focus == "sidebar" then
    return shallow_merge(state, { focus = "prompt" }), {}
  end
  if not state.show_sidebar then return state, {} end
  -- Empty sidebar refuses focus unless it exposes the bounded completed-run
  -- inspection target. That target has no ordinary row, but focusing the pane
  -- is still how its visible Space hint becomes actionable.
  local now = tui.now_ms()
  if #run_panel.row_model(state, now) == 0
      and run_panel.recent_completed(state.runs, now) == nil then
    local toasts = {}
    for _, t in ipairs(state.toasts or {}) do toasts[#toasts + 1] = t end
    toasts[#toasts + 1] = {
      id            = "empty-sidebar-" .. tostring(tui.now_ms()),
      text          = "can't focus an empty sidebar",
      level         = "warn",
      started_at_ms = tui.now_ms(),
      ttl_ms        = 2500,
    }
    return shallow_merge(state, { toasts = toasts }), {}
  end
  return shallow_merge(state, {
    focus          = "sidebar",
    sidebar_cursor = state.sidebar_cursor or 1,
  }), {}
end

local function handle_toggle_expand(_msg, state)
  if type(tui.virtual_scroll_invalidate) == "function" then
    tui.virtual_scroll_invalidate("chat")
  end
  height_cache.invalidate_all()
  local expanded = not state.expanded_details
  return shallow_merge(state, {
    expanded_details = expanded,
    raw_tool_id = expanded and state.raw_tool_id or NIL_SENTINEL,
  }), {}
end

local function handle_toggle_tool_raw(_msg, state)
  if not state.expanded_details then return state, {} end
  local entries = state.entries or {}
  for i = #entries, 1, -1 do
    local entry = entries[i]
    if entry.kind == "tool_call" then
      height_cache.invalidate_all()
      local raw_tool_id = state.raw_tool_id == entry.id and NIL_SENTINEL or entry.id
      return shallow_merge(state, { raw_tool_id = raw_tool_id }), {}
    end
  end
  return state, {}
end

local function handle_help_key(_msg, state)
  if state.input_value == "" then
    return shallow_merge(state, { popup = { variant = "help" } }), {}
  end
  return state, {}
end

local function apply_control_decisions(state, decisions, metadata)
  local effects = {}
  if metadata and metadata.restored_queue then height_cache.invalidate_all() end
  for _, decision in ipairs(decisions) do
    if decision.kind == "schedule_escape_timeout" then
      effects[#effects + 1] = {
        kind = "dispatch_after", delay_ms = decision.delay_ms,
        body = chat_protocol.escape_timeout { token = decision.token },
      }
    elseif decision.kind == "steer_queued" then
      effects[#effects + 1] = {
        kind = "send_to", target = "engine", body = chat_protocol.nudged {},
      }
    elseif decision.kind == "hard_stop_lead" then
      state = close_and_flush_lead_unit(state)
      effects[#effects + 1] = {
        kind = "send_to", target = "engine",
        body = chat_protocol.cancel_requested { drop_queued = true, turn_id = decision.turn_id },
      }
    elseif decision.kind == "terminate_all_workflows" then
      effects[#effects + 1] = {
        kind = "send_to", target = "engine",
        body = chat_protocol.workflows_terminate_requested { scope = "all" },
      }
    elseif decision.kind == "terminate_workflow" then
      effects[#effects + 1] = {
        kind = "send_to", target = "engine",
        body = chat_protocol.workflows_terminate_requested {
          scope = "one",
          run_id = decision.run_id,
        },
      }
      effects[#effects + 1] = {
        kind = "send_to", target = "mag",
        body = graph_protocol.kill_run { run_id = decision.run_id },
      }
    end
  end
  return state, effects
end

local function handle_escape_timeout(msg, state)
  return apply_control_decisions(workflow_controls.escape_timeout(state, msg.token))
end

local function permission_response(popup, approved)
  return {
    kind = "send_to", target = "engine",
    body = approval_protocol.permission_decided {
      id = popup.id,
      decision = approved and "approve" or "deny",
    },
  }
end

local function resolve_permission(state, approved)
  local popup = state.popup
  return shallow_merge(state, pop_next_popup(state)), {
    permission_response(popup, approved),
  }
end

local function handle_escape(_msg, state)
  -- 1a) Info / warning / error popups: Esc dismisses the popup only
  -- (toasts stay). Matches the same Enter/Q path in route_keys_and_popups.
  if state.popup
     and (state.popup.variant == "info"
       or state.popup.variant == "warning"
       or state.popup.variant == "error") then
    return shallow_merge(state, { popup = NIL_SENTINEL }), {}
  end
  -- The idle rewind picker shares the second-Esc window with the global
  -- kill rung. Only a timely third Esc reaches workflow controls; later Esc
  -- dismisses the picker without starting another gesture.
  if state.popup and state.popup.variant == "rewind_picker" then
    local now_ms = tui.now_ms()
    if state.escape_count == 2 and state.escape_token ~= nil
        and state.last_esc_ms ~= nil
        and now_ms - state.last_esc_ms <= workflow_controls.ESCAPE_DELAY_MS then
      local next_state, effects = apply_control_decisions(workflow_controls.escape(state, now_ms))
      return shallow_merge(next_state, { popup = NIL_SENTINEL }), effects
    end
    return shallow_merge(state, {
      popup = NIL_SENTINEL,
      last_esc_ms = NIL_SENTINEL,
      escape_token = NIL_SENTINEL,
      escape_count = NIL_SENTINEL,
    }), {}
  end
  -- 1b) close popup or toasts
  local has_toast = state.toasts and #state.toasts > 0
  if state.popup or has_toast then
    -- Tool permission ESC = deny.
    if state.popup and state.popup.variant == "tool_permission" then
      return resolve_permission(state, false)
    end
    return shallow_merge(state, { popup = NIL_SENTINEL, toasts = {} }), {}
  end
  -- A committed request cannot be cancelled locally. Consume Esc until the
  -- manager settles it so another gesture cannot issue a competing rewind or
  -- accidentally enter the lead-interrupt state machine.
  if state.pending_rewind ~= nil then return state, {} end
  -- 1c) sidebar focused → hand focus back to the prompt. Sits before
  -- the interrupt path deliberately: Esc while navigating the sidebar
  -- is "leave the pane", never "cancel the turn".
  if state.focus == "sidebar" then
    return shallow_merge(state, { focus = "prompt" }), {}
  end
  -- 2) close completion dropdown (slash or @-path)
  if state.completion ~= nil then
    return shallow_merge(state, { completion = NIL_SENTINEL }), {}
  end
  -- 3) cancel prompt-history navigation (clear recalled value)
  if state.history_cursor ~= nil then
    return shallow_merge(state, {
      input_value    = "",
      history_cursor = NIL_SENTINEL,
    }), {}
  end
  -- 4) Double Esc rewinds only while the lead is idle. During a lead turn the
  -- existing control machine keeps its interrupt/terminate semantics.
  local now_ms = tui.now_ms()
  local second_escape = state.escape_token ~= nil and state.last_esc_ms ~= nil
    and state.escape_count == 1
    and now_ms - state.last_esc_ms <= workflow_controls.ESCAPE_DELAY_MS
  local lead_active = state.pending or state.active_turn_id ~= nil
  if second_escape and not lead_active then
    local prompts = state.conversation_projection.user_prompts or {}
    local armed, effects = apply_control_decisions(workflow_controls.arm_rewind(state, now_ms))
    return shallow_merge(armed, {
      popup = {
        variant = "rewind_picker",
        prompts = prompts,
        cursor = math.max(1, #prompts),
        expected_head = state.conversation_projection.history_head or {},
      },
    }), effects
  end
  return apply_control_decisions(workflow_controls.escape(state, now_ms))
end

-- ── session lifecycle ─────────────────────────────────────────────────

local function lifecycle_id(value)
  return type(value) == "string" and value ~= ""
end

local function matches_active_session(msg, state)
  return state.session_producer_id ~= nil and msg.session_id == state.session_id
    and msg.producer_id == state.session_producer_id
end

local function clear_opening()
  return {
    resume_opening = NIL_SENTINEL,
    resume_loading = NIL_SENTINEL,
    replay_mode = NIL_SENTINEL,
    replay_chunk_active = NIL_SENTINEL,
  }
end

local function handle_session_end(msg, state, account_ids)
  if state.replay_chunk_active or not matches_active_session(msg, state) then return state, {} end
  state = shallow_merge(state, clear_opening())
  run_bindings = mag_run_bindings.new()
  state = close_and_flush_lead_unit(state)
  return shallow_merge(state, {
    session_producer_id = NIL_SENTINEL,
    in_flight = NIL_SENTINEL,
    pending = false,
    turn_started_at = NIL_SENTINEL,
    last_turn_duration_ms = NIL_SENTINEL,
    active_turn_id = NIL_SENTINEL,
    active_turn_entry_start = NIL_SENTINEL,
    stats = {},
    current_context_tokens = NIL_SENTINEL,
    usage = clear_session_usage(state, account_ids),
    raw_tool_id = NIL_SENTINEL,
    raw_selector = raw_selector.initial(),
    popup = NIL_SENTINEL,
    popup_queue = NIL_SENTINEL,
    toasts = {},
    completion = NIL_SENTINEL,
    last_esc_ms = NIL_SENTINEL,
    escape_token = NIL_SENTINEL,
    escape_count = NIL_SENTINEL,
    pending_rewind = NIL_SENTINEL,
    rewind_notice = NIL_SENTINEL,
    runs = {},
    node_previews = {}, mag_arrivals = {}, mag_firings = {}, capability_owners = {},
    scope_to_run = {},
    sidebar_folds = {},
    conversation_id = NIL_SENTINEL,
    conversation_projection = conversation_projection.new(),
    instruction_notice_ids = {},
    completed_resume_id = NIL_SENTINEL,
    model_from_history = NIL_SENTINEL,
    model_selected_by_user = NIL_SENTINEL,
    pending_model_selection = NIL_SENTINEL,
  }), {}
end

local function handle_session_start(msg, state, account_ids)
  if state.replay_chunk_active or not lifecycle_id(msg.session_id) or not lifecycle_id(msg.producer_id)
      or (msg.request_id ~= nil and not lifecycle_id(msg.request_id)) then return state, {} end
  local resuming = msg.from_resume == true and lifecycle_id(msg.resume_id)
  local fresh = (msg.from_resume == nil or msg.from_resume == false) and msg.resume_id == nil
  if not resuming and not fresh then return state, {} end
  local pending_transition = state.pending_session_transition
  if pending_transition ~= nil then
    if msg.request_id ~= pending_transition.request_id then return state, {} end
    if pending_transition.operation == "resume" then
      if not resuming or msg.session_id ~= pending_transition.session_id then return state, {} end
    elseif pending_transition.operation ~= "new" or not fresh then return state, {} end
    state = reset_for_frontend_replacement(shallow_merge(state, { pending_session_transition = NIL_SENTINEL }))
  elseif state.session_producer_id ~= nil
      or (msg.request_id ~= nil and not (state.session_id == nil and resuming)) then
    return state, {}
  end
  run_bindings = mag_run_bindings.new()
  local runs = state.runs
  if os.getenv("NEFOR_TEST_SIDEBAR_OVERFLOW") == "1" and next(runs or {}) == nil then
    local nodes = {}
    for i = 1, 20 do
      nodes[string.format("fixture-%02d.member", i)] = {
        reasoner = "test-fixture", status = "pending", started_at_ms = 0,
        finished_at_ms = nil, seq = i,
      }
    end
    runs = {
      ["sidebar-overflow-fixture"] = {
        run_id = "sidebar-overflow-fixture", run_name = "sidebar-overflow-fixture",
        principal = "test", total_nodes = 20, started_at_ms = 0, nodes = nodes,
        completed_at_ms = nil, status = nil, rejected = 0, noops = 0, actor_seq = 20,
      },
    }
  elseif os.getenv("NEFOR_TEST_SIDEBAR_OVERFLOW") ~= "1" then
    runs = {}
  end
  return shallow_merge(state, {
    session_id = msg.session_id,
    -- Cold-start resumes also need a correlated failure surface, even when
    -- the requester did not ask sessions to emit progress/loading updates.
    resume_loading = msg.from_resume and {
      session_id = msg.session_id, request_id = msg.request_id, replayed = 0,
    } or NIL_SENTINEL,
    session_producer_id = msg.producer_id,
    resume_opening = resuming and { request_id = msg.request_id, resume_id = msg.resume_id } or NIL_SENTINEL,
    replay_mode = msg.from_resume and true or NIL_SENTINEL,
    replay_chunk_active = NIL_SENTINEL,
    runs = runs,
    node_previews = {}, mag_arrivals = {}, mag_firings = {}, capability_owners = {}, scope_to_run = {},
    conversation_id = NIL_SENTINEL,
    conversation_projection = conversation_projection.new(),
    instruction_notice_ids = {},
    completed_resume_id = NIL_SENTINEL,
    model_from_history = NIL_SENTINEL,
    model_selected_by_user = NIL_SENTINEL,
    pending_model_selection = NIL_SENTINEL,
    usage = clear_session_usage(state, account_ids),
  }), {}
end

-- The adapter admits only authoritative lifecycle rows, including real chunk
-- delimiters. These checks correlate them to the UI's accepted transition.
local function matches_opening(msg, state)
  local opening = state.resume_opening
  return opening ~= nil and matches_active_session(msg, state)
    and msg.request_id == opening.request_id and msg.resume_id == opening.resume_id
end

local function handle_transition_failed(msg, state)
  if not lifecycle_id(msg.producer_id) or not lifecycle_id(msg.message) then return state, {} end
  local pending = state.pending_session_transition
  local pending_matches = pending ~= nil and msg.request_id == pending.request_id
    and msg.operation == pending.operation and msg.resume_id == nil
    and (msg.before_activation == nil or msg.before_activation == true)
    and (state.session_producer_id == nil or msg.producer_id == state.session_producer_id)
    and ((msg.operation == "new" and msg.session_id == nil)
      or (msg.operation == "resume" and msg.session_id == pending.session_id))
  local opening_matches = msg.operation == "resume" and msg.before_activation == nil
    and matches_opening(msg, state)
  if not pending_matches and not opening_matches then return state, {} end
  local patch = {}
  if pending_matches then patch.pending_session_transition = NIL_SENTINEL end
  if opening_matches then
    patch = clear_opening()
    patch.pending = false
    patch.turn_started_at = NIL_SENTINEL
  end
  local next_state = shallow_merge(state, patch)
  return transcript.push_entry(next_state, Entry.error("Session switch failed", msg.message, true)), {}
end

local function handle_resume_loading(_msg, state)
  -- The opening already creates the loading indicator, even on cold resume.
  -- A delayed duplicate must not reset progress or change its identity.
  return state, {}
end

local function handle_replay_start(msg, state)
  if state.replay_chunk_active or not matches_opening(msg, state) then return state, {} end
  return shallow_merge(state, {
    replay_chunk_active = true,
    resume_loading = shallow_merge(state.resume_loading, { total = msg.count }),
  }), {}
end

local function handle_replay_progress(msg, state)
  if state.replay_chunk_active or not matches_opening(msg, state)
      or type(msg.replayed) ~= "number" then return state, {} end
  return shallow_merge(state, {
    resume_loading = shallow_merge(state.resume_loading, {
      replayed = math.max(state.resume_loading.replayed, msg.replayed),
      total = msg.total,
    }),
  }), {}
end

local function handle_replay_end(msg, state)
  if not state.replay_chunk_active or not matches_opening(msg, state) then return state, {} end
  return shallow_merge(state, { replay_chunk_active = NIL_SENTINEL }), {}
end

-- A reopened session cannot finish a compaction its old engine started, so a
-- restored pending entry without a terminal fact is shown as interrupted.
local function interrupt_restored_compactions(state)
  local entries, changed = {}, false
  for i, entry in ipairs(state.entries or {}) do
    if type(entry) == "table" and entry.kind == "compaction" and entry.status == "pending" then
      local copy = {}
      for k, v in pairs(entry) do copy[k] = v end
      copy.status = "interrupted"
      entries[i] = Entry.compaction(copy)
      changed = true
    else
      entries[i] = entry
    end
  end
  if not changed then return state end
  return shallow_merge(state, { entries = entries })
end

local function handle_resume_done(msg, state)
  if state.replay_chunk_active or not matches_opening(msg, state) then return state, {} end
  -- The loop publishes restored generation after the recorder finishes replay.
  local patch = clear_opening()
  patch.completed_resume_id = msg.resume_id
  return shallow_merge(interrupt_restored_compactions(state), patch), {}
end

-- ── inbound chat-contract events ──────────────────────────────────────

local function handle_instruction_notice(msg, state)
  local invocation = msg.invocation
  local notice_id = msg.notice_id
  local valid_provenance = type(invocation) == "table"
      and type(invocation.session_id) == "string" and invocation.session_id ~= ""
      and type(invocation.run_id) == "string" and invocation.run_id ~= ""
      and type(invocation.run_scope) == "string" and invocation.run_scope ~= ""
      and type(invocation.actor_id) == "string" and invocation.actor_id ~= ""
      and type(invocation.capability_id) == "string" and invocation.capability_id ~= ""
      and invocation.capability_id:sub(1, #invocation.run_scope + 1)
        == invocation.run_scope .. "/"
  if msg._event_source ~= "engine"
      or not valid_provenance
      or not run_bindings.validate(invocation, state.session_id)
      or type(notice_id) ~= "string" or notice_id == ""
      or type(msg.path) ~= "string" or msg.path == ""
      or type(msg.text) ~= "string" or msg.text == "" then
    return state, {}
  end
  if invocation.principal == "subagent" then
    -- Instruction notices remain visible in the lead transcript only; actor
    -- details are projected locally from generic MAG and provider traffic.
    return state, {}
  end
  if invocation.principal ~= "lead" then
    return state, {}
  end
  if (state.scope_to_run or {})[invocation.run_scope] ~= invocation.run_id then
    return state, {}
  end
  local seen = state.instruction_notice_ids or {}
  if seen[notice_id] then return state, {} end
  local next_seen = {}
  for id, value in pairs(seen) do next_seen[id] = value end
  next_seen[notice_id] = true
  local next_state = shallow_merge(state, { instruction_notice_ids = next_seen })
  return transcript.push_entry(next_state,
    Entry.agents_md(msg.path, msg.dir or msg.path, msg.text, notice_id)), {}
end

local function handle_chat_submit(msg, state)
  if msg._event_source ~= "startup" then return state, {} end
  local text = msg.text or ""
  if #text == 0 then return state, {} end
  state = shallow_merge(state, {
    rewind_notice = NIL_SENTINEL,
    pending_rewind = NIL_SENTINEL,
    pending = true,
  })
  return queued_input.observe_external_submit(state, text, msg.submission_id), {}
end

local function handle_message(msg, state)
  local text = msg.text or ""
  if #text == 0 then return state, {} end
  local role = msg.role or "system"
  if role == "user" then
    local reconciled, matched = queued_input.reconcile_echo(
      state, msg.submission_ids, msg.message_id, msg.turn_id, text)
    if matched then return reconciled, {} end
  end
  local turn_state = role == "system"
    and { pending = false, turn_started_at = NIL_SENTINEL }
    or  {}

  if role == "system" then
    return transcript.push_entry(shallow_merge(state, turn_state),
      Entry.system(text)
    ), {}
  end
  local entry = Entry.user(text)
  entry = Entry.bind_canonical(entry, msg.message_id, msg.turn_id)
  return transcript.push_entry(shallow_merge(state, turn_state), entry), {}
end

local function handle_error_append(msg, state)
  local title = type(msg.title) == "string" and msg.title or "Something went wrong"
  local message = type(msg.message) == "string" and msg.message or "The operation failed."
  -- A live delivery error is not a terminal event for the lead's current turn.
  if msg.non_terminal == true then
    if state.replay_chunk_active then return state, {} end
    return transcript.push_entry(state, Entry.error(title, message, msg.retryable)), {}
  end
  local next_state = shallow_merge(state, {
    pending = false,
    turn_started_at = NIL_SENTINEL,
  })
  if msg.code == "mag_queue_overflow" then
    -- Keep completed history. An active workflow cannot produce any more
    -- observations, and must not keep showing as busy or as a known failure.
    local runs = {}
    for id, run in pairs(next_state.runs or {}) do
      if run.completed_at_ms then runs[id] = run end
    end
    next_state = shallow_merge(next_state, {
      runs = runs,
      in_flight = NIL_SENTINEL,
      active_turn_id = NIL_SENTINEL,
      active_turn_entry_start = NIL_SENTINEL,
      turn_discarded_assistant = NIL_SENTINEL,
    })
    next_state = queued_input.discard(next_state)
    next_state = preview_state.prune(next_state, runs)
  end
  next_state = transcript.push_entry(next_state,
    Entry.error(title, message, msg.retryable))
  return transcript.flush_graph_results(next_state), {}
end

local function handle_request_completed(msg, state)
  if state.replay_mode or msg.session_id ~= state.session_id or msg.status ~= "error"
      or type(msg.error) ~= "table" or msg.error.code ~= "lead_run_ended" then
    return state, {}
  end
  local next_state, matched = queued_input.reject(state, msg.request_id)
  if not matched then return state, {} end
  return transcript.push_entry(next_state,
    Entry.error("Lead unavailable", "Lead host has ended; open a new session", false)), {}
end

local function handle_actor_failure(msg, state)
  return transcript.push_entry(state,
    Entry.error("Lua actor failed: " .. msg.actor, msg.message)), {}
end

-- Provider observations become visible only after conversation-manager has
-- correlated and recorded them. Raw observations are not a second authority.
local function handle_context_usage(_, state)
  return state, {}
end

local function handle_usage_values(msg, state)
  local usage = shallow_merge(state.usage or {}, {})
  for _, value in ipairs(msg.values or {}) do
    if type(value.usage_id) == "string" and type(value.usage) == "table" then
      usage[value.usage_id] = value.usage
    end
  end
  local popup = state.popup
  if popup and ((popup.usage_request_id ~= nil
        and popup.usage_request_id == msg.request_id)
      or (popup.usage_subscription_id ~= nil
        and popup.usage_subscription_id == msg.subscription_id)) then
    local values = {}
    for usage_id, value in pairs(usage) do
      if type(value) == "table" and value.kind ~= "unknown" then
        values[#values + 1] = { usage_id = usage_id, usage = value }
      end
    end
    table.sort(values, function(a, b) return a.usage_id < b.usage_id end)
    local body = usage_view.markdown(values, os.time, os.date)
    local unavailable = popup.usage_unavailable or {}
    if #unavailable > 0 then
      body = body .. "\n\nUnavailable: `" .. table.concat(unavailable, "`, `") .. "`."
    end
    popup = { variant = "info", title = "usage", body = body,
      usage_request_id = msg.request_id, usage_subscription_id = msg.subscription_id,
      usage_unavailable = unavailable }
  end
  return shallow_merge(state, { usage = usage, popup = popup }), {}
end

local function handle_usage_unavailable(msg, state)
  if not (state.popup and state.popup.usage_request_id == msg.request_id) then
    return state, {}
  end
  local ids = {}
  for _, usage_id in ipairs(msg.usage_ids or {}) do ids[#ids + 1] = tostring(usage_id) end
  table.sort(ids)
  local detail = #ids > 0 and ("\n\nUnavailable: `" .. table.concat(ids, "`, `") .. "`.") or ""
  return shallow_merge(state, { popup = shallow_merge(state.popup, {
    body = state.popup.body .. detail,
    usage_unavailable = ids,
  }) }), {}
end

local function handle_usage_error(msg, state)
  if not (state.popup and ((state.popup.usage_request_id ~= nil
        and state.popup.usage_request_id == msg.request_id)
      or (state.popup.usage_subscription_id ~= nil
        and state.popup.usage_subscription_id == msg.subscription_id))) then
    return state, {}
  end
  return shallow_merge(state, { popup = { variant = "error", title = "usage",
    body = msg.message or "Could not refresh usage." } }), {}
end

local function handle_tool_start(msg, state)
  if type(msg.id) ~= "string" or msg.id == "" then
    error("tool projection: exchange id must be a non-empty string")
  end
  if type(msg.name) ~= "string" or msg.name == "" then
    error("tool projection " .. msg.id .. ": name must be a non-empty string")
  end
  if msg.input == nil then
    error("tool projection " .. msg.id .. ": arguments must be present")
  end
  local input_str
  if type(msg.input) == "string" then input_str = msg.input
  elseif type(msg.input) == "table" then input_str = "(object)"
  else input_str = tostring(msg.input) end
  local raw_input = msg.input
  local contract = (state.tool_displays or {})[msg.name]
  local next_state = transcript.upsert_tool_call(
    state, msg.id, msg.name, input_str,
    type(msg.input) == "table" and msg.input or nil,
    contract, raw_input, msg.turn_id)
  return refresh_prompt_completion(next_state), {}
end

local function handle_tool_register(msg, state)
  -- Session history may contain an older persisted catalog. A live gate
  -- registration already established in this process is authoritative;
  -- replay only rebuilds the catalog on cold start / late attachment.
  if state.replay_mode and state.tool_displays_live then return state, {} end
  local displays = {}
  for _, spec in ipairs(msg.tools or {}) do
    if type(spec.name) ~= "string" or spec.name == "" then
      error("tool.register: tool name must be a non-empty string")
    end
    local ok, err = tool_display.validate(spec.display)
    if not ok then error("tool.register " .. spec.name .. ": " .. tostring(err)) end
    displays[spec.name] = spec.display
  end
  local patch = { tool_displays = displays }
  if not state.replay_mode then patch.tool_displays_live = true end
  return shallow_merge(state, patch), {}
end

local function handle_tool_end(msg, state)
  if type(msg.id) ~= "string" or msg.id == "" then
    error("tool projection: completed exchange id must be a non-empty string")
  end
  if msg.output == nil then
    error("tool projection " .. msg.id .. ": result or error must be present")
  end
  local next_state = transcript.attach_tool_end(
    state, msg.id, msg.output, msg.error == true, msg.completion_delivery)
  next_state = transcript.flush_graph_results_if_stable(next_state)
  return refresh_prompt_completion(next_state), {}
end

local function handle_graph_result_append(msg, state)
  return transcript.append_graph_result(state,
    Entry.graph_result(
      msg.run_id or "",
      msg.status or "success",
      msg.nodes or {},
      msg.output,
      msg.error,
      msg.duration_ms,
      msg.run_name,
      msg.invocation_label,
      msg.invocation_kind)
  ), {}
end

local function handle_popup(msg, state)
  if state.replay_mode then return state, {} end
  local v = msg.level or "info"
  return shallow_merge(state, {
    popup = {
      variant = v,
      title   = msg.title or v,
      body    = msg.message or msg.text or "",
      source  = msg.source,
    },
  }), {}
end

local function handle_toast(msg, state)
  if state.replay_mode then return state, {} end
  local now = tui.now_ms()
  local ttl = msg.ttl_ms or 2000
  local toasts = {}
  for _, t in ipairs(state.toasts or {}) do toasts[#toasts + 1] = t end
  toasts[#toasts + 1] = {
    id            = msg.id or tostring(now) .. "-" .. tostring(#toasts + 1),
    text          = msg.text or "",
    level         = msg.level or "info",
    started_at_ms = now,
    ttl_ms        = ttl,
  }
  return shallow_merge(state, { toasts = toasts }), {}
end

local selection_lookups = {
  reasoning_default = function(provider, model)
    local k = model_key(provider, model)
    return k ~= nil and model_reasoning_defaults[k] or nil
  end,
  context_window = function(provider, model)
    return model_context_windows[model_key(provider, model)]
  end,
  max_context_window = function(provider, model)
    local key = model_key(provider, model)
    local maximum, regular = model_max_context_windows[key], model_context_windows[key]
    if maximum and regular and maximum < regular then return nil end
    return maximum
  end,
}

local function handle_model_set_ack(msg, state)
  if state.replay_mode then return state, {} end
  return model_selection.acknowledge(state, msg, selection_lookups), {}
end

local function handle_model_set_failed(msg, state)
  if state.replay_mode then return state, {} end
  local next_state, rolled_back = model_selection.reject(state, msg)
  if not rolled_back then return state, {} end
  return shallow_merge(next_state, {
    popup = {
      variant = "warning",
      title = "/model",
      body = "`" .. tostring(msg.provider or "?") .. " " .. tostring(msg.model or "?")
        .. "` was not accepted.\n" .. tostring(msg.error or msg.message
          or "The provider rejected the model."),
    },
  }), {}
end

local function handle_reasoning_set_ack(msg, state)
  if state.replay_mode then return state, {} end
  return shallow_merge(state, {
    provider = msg.provider or state.provider,
    reasoning_effort = msg.effort or msg.reasoning_effort or state.reasoning_effort,
  }), {}
end

local function handle_models_listed(msg, state)
  local active_ctx, active_max = nil, nil
  for _, item in ipairs({ { "context_windows", model_context_windows },
      { "max_context_windows", model_max_context_windows } }) do
    if type(msg.provider) == "string" then
      local prefix = msg.provider .. "\0"
      for key in pairs(item[2]) do
        if key:sub(1, #prefix) == prefix then item[2][key] = nil end
      end
    end
    for model_id, ctx_size in pairs(msg[item[1]] or {}) do
      local key = model_key(msg.provider, model_id)
      if key and context_usage.integer(ctx_size) and ctx_size > 0 then item[2][key] = ctx_size end
    end
  end
  if msg.provider == state.provider then
    local key = model_key(state.provider, state.model)
    active_ctx = model_context_windows[key]
    active_max = model_max_context_windows[key]
    if active_max and active_ctx and active_max < active_ctx then active_max = nil end
  end
  local active_effort = nil
  if type(msg.model_capabilities) == "table" then
    local provider = msg.provider or ""
    for model_id, caps in pairs(msg.model_capabilities) do
      local reasoning = type(caps) == "table" and caps.reasoning or nil
      local default = type(reasoning) == "table" and reasoning.default or nil
      local k = model_key(provider, model_id)
      if k ~= nil and type(default) == "string" and #default > 0 then
        model_reasoning_defaults[k] = default
        if provider == state.provider and model_id == state.model then
          active_effort = default
        end
      end
    end
  end
  -- The catalog is surface state, not picker state: a bare `/model <model>`
  -- decides uniqueness from it whether or not a picker was ever opened.
  local next_state = shallow_merge(state, {
    model_catalog = model_selection.absorb_catalog(
      state.model_catalog, msg.provider, msg.models),
  })
  if msg.provider == state.provider then
    next_state = shallow_merge(next_state, {
      max_tokens       = active_ctx or NIL_SENTINEL,
      max_context_tokens = active_max or NIL_SENTINEL,
      -- A restored selection's nil is not an uninitialized default.
      reasoning_effort = not state.model_from_history and not state.reasoning_effort and active_effort or nil,
    })
  end
  -- Update the open model_picker popup if one is up; otherwise drop.
  if not (next_state.popup and next_state.popup.variant == "model_picker") then
    return next_state, {}
  end
  local provider = msg.provider or ""
  local list = msg.models or {}
  local models = {}
  if type(list) == "table" then
    for _, m in ipairs(list) do models[#models + 1] = tostring(m) end
  end
  table.sort(models)
  local new_providers = {}
  local found = false
  for _, prov in ipairs(next_state.popup.providers or {}) do
    if prov.name == provider then
      new_providers[#new_providers + 1] = shallow_merge(prov, { models = models })
      found = true
    else
      new_providers[#new_providers + 1] = prov
    end
  end
  if not found then
    new_providers[#new_providers + 1] = {
      name = provider, state = state.auth and state.auth[provider] or "unknown",
      models = models,
    }
    table.sort(new_providers, function(a, b) return a.name < b.name end)
  end
  local prev_awaiting = next_state.popup.awaiting or {}
  local new_awaiting = {}
  for k, v in pairs(prev_awaiting) do new_awaiting[k] = v end
  new_awaiting[provider] = nil
  return shallow_merge(next_state, {
    popup = shallow_merge(next_state.popup, {
      providers = new_providers,
      awaiting  = new_awaiting,
    }),
  }), {}
end

local function handle_auth_status(msg, state)
  local provider = msg.provider or ""
  local status = msg.status or msg.state or "unknown"
  if provider == "" then return state, {} end
  local auth = {}
  for k, v in pairs(state.auth or {}) do auth[k] = v end
  auth[provider] = status
  local supports = {}
  for k, v in pairs(state.supports_login or {}) do supports[k] = v end
  if msg.supports_login ~= nil then
    supports[provider] = msg.supports_login and true or false
  end
  local usage = {}
  for k, v in pairs(state.usage or {}) do usage[k] = v end
  local new_popup = state.popup
  if state.popup and state.popup.variant == "model_picker"
     and state.popup.providers then
    local found_section = false
    local new_providers = {}
    for _, prov in ipairs(state.popup.providers) do
      if prov.name == provider then
        found_section = true
        new_providers[#new_providers + 1] = shallow_merge(prov, { state = status })
      else
        new_providers[#new_providers + 1] = prov
      end
    end
    if not found_section then
      new_providers[#new_providers + 1] = {
        name = provider, state = status, models = {},
      }
      table.sort(new_providers, function(a, b) return a.name < b.name end)
    end
    new_popup = shallow_merge(state.popup, { providers = new_providers })
  end
  -- A pending selection can only ever be acknowledged by the provider that
  -- owns it. If that provider stops being reachable the request is dead; roll
  -- back rather than leave the surface waiting on an ack that cannot arrive.
  local next_state = shallow_merge(state, {
    auth = auth,
    supports_login = supports,
    usage = usage,
    popup = new_popup,
  })
  return select(1, model_selection.provider_unavailable(next_state, provider, status)), {}
end

local function handle_tool_popup_request(msg, state)
  if state.replay_mode then return state, {} end
  local args = msg.args
  local body
  if msg.input_pretty ~= nil then
    body = tostring(msg.input_pretty)
  elseif type(args) == "table" then
    body = format_args(args)
  elseif args ~= nil then
    body = tostring(args)
  else
    body = ""
  end
  -- The gate says why it is asking (for example which nodes of a workflow
  -- could not be shown to be safe).
  if type(msg.reason) == "string" and msg.reason ~= "" then
    body = msg.reason .. (body ~= "" and "\n\n" .. body or "")
  end
  local new_popup = {
    variant = "tool_permission",
    tool    = msg.tool or msg.name or "?",
    id      = msg.id,
    body    = body,
    source  = msg.source,
  }
  return enqueue_permission_popup(state, new_popup), {}
end

local function handle_tool_permission_closed(msg, state)
  local function matches(popup)
    return is_permission_popup(popup) and popup.id == msg.id
  end
  local queue = {}
  for _, popup in ipairs(state.popup_queue or {}) do
    if not matches(popup) then queue[#queue + 1] = popup end
  end
  if matches(state.popup) then
    local next_popup = table.remove(queue, 1)
    return shallow_merge(state, { popup = next_popup or NIL_SENTINEL,
      popup_queue = #queue > 0 and queue or NIL_SENTINEL }), {}
  end
  if #queue == #(state.popup_queue or {}) then return state, {} end
  return shallow_merge(state, { popup_queue = #queue > 0 and queue or NIL_SENTINEL }), {}
end

local function handle_gate_mode_changed(msg, state)
  -- The gate's live mode can change between replay chunks. Ignore only
  -- announcements inside the replay frame, not the whole loading period.
  if state.replay_chunk_active then return state, {} end
  local mode = msg.mode
  if mode == "normal" then mode = "safe" end
  if mode ~= "safe" and mode ~= "auto" and mode ~= "yolo" then return state, {} end
  return shallow_merge(state, { gate_mode = mode }), {}
end

-- ── MAG kernel observation ────────────────────────────────────────────
--
-- The mag plugin relays the kernel's `mag.*` lifecycle stream onto the bus
-- as broadcasts; the chat surface consumes them to drive the sidebar run
-- panel. Kernel runs are concurrent
-- (the lead's own turn-program overlaps its dispatched sub-runs), and
-- every event carries its `run_id` — panel state keys straight off it,
-- so overlapping runs render independently.

local function finish_projection_update(state, next, msg)
  if next ~= state and state.popup and state.popup.variant == "node_inspector"
      and state.popup.run_id == msg.run_id
      and (state.popup.actor_id == nil or state.popup.actor_id == msg.id
        or state.popup.actor_id == msg.from) then
    local at_end = false
    local ok, position = pcall(tui.scroll_position, "popup_node_inspector")
    if ok and type(position) == "table" then
      at_end = (position.offset or 0) >= math.max(0,
        (position.content_height or 0) - (position.viewport_height or 0))
    end
    if not at_end then
      next = shallow_merge(next, { popup = shallow_merge(state.popup, { unseen = true }) })
    end
  end
  return next, {}
end

local function handle_mag_arrival(msg, state)
  if state.replay_mode then return state, {} end
  return finish_projection_update(state, preview_state.arrival(state, msg, tui.now_ms()), msg)
end

local function handle_mag_arrival_artifact(msg, state)
  if state.replay_mode or msg._event_source ~= "mag" then return state, {} end
  return preview_state.arrival_artifact(state, msg), {}
end

local function handle_mag_firing(msg, state)
  if state.replay_mode then return state, {} end
  return finish_projection_update(state, preview_state.firing(state, msg, tui.now_ms()), msg)
end

local function handle_mag_diagnostic(msg, state)
  if state.replay_mode then return state, {} end
  return finish_projection_update(state, preview_state.diagnostic(state, msg, tui.now_ms()), msg)
end

local function handle_mag_run_started(msg, state)
  local run_id = msg.run_id
  if type(run_id) ~= "string" or run_id == "" then return state, {} end
  run_bindings.bind(msg, msg._event_source)
  -- Scope bindings are safe replay state: lead instruction notices need the
  -- same run/scope validation while rebuilding the transcript. Historical run
  -- panels and agent streams remain intentionally unreconstructed.
  state = preview_state.set_scope(state, msg.scope, run_id)
  if state.replay_mode then return state, {} end
  return run_panel.mag_run_started(state, run_id, msg.run_name, msg.principal, tui.now_ms()), {}
end

local function handle_mag_actor_spawned(msg, state)
  if state.replay_mode then return state, {} end
  local run_id = msg.run_id
  local id = msg.id
  if type(run_id) ~= "string" or type(id) ~= "string" or id == "" then return state, {} end
  local next = run_panel.actor_spawned(state, run_id, id, msg.factory, msg.spec, tui.now_ms())
  return preview_state.spawn(next, run_id, id, msg.factory, msg.spec, tui.now_ms()), {}
end

local function handle_mag_nodes_declared(msg, state)
  if state.replay_mode or type(msg.run_id) ~= "string" then return state, {} end
  return run_panel.nodes_declared(state, msg.run_id, msg.nodes), {}
end

local function handle_mag_actor_ready(msg, state)
  if state.replay_mode then return state, {} end
  local run_id = msg.run_id
  local id = msg.id
  if type(run_id) ~= "string" or type(id) ~= "string" or id == "" then return state, {} end
  local now = tui.now_ms()
  return preview_state.lifecycle(run_panel.actor_ready(state, run_id, id, now), run_id, id, "idle", now), {}
end

-- The kernel's per-actor activity window (mag.actor_busy / mag.actor_idle):
-- members tick only while actually working, so the panel shows the loop
-- cycling instead of every row mirroring the run's wall clock.
local function handle_mag_actor_busy(msg, state)
  if state.replay_mode then return state, {} end
  local run_id = msg.run_id
  local id = msg.id
  if type(run_id) ~= "string" or type(id) ~= "string" or id == "" then return state, {} end
  local now = tui.now_ms()
  return preview_state.lifecycle(run_panel.actor_busy(state, run_id, id, now), run_id, id, "working", now), {}
end

local function handle_mag_actor_idle(msg, state)
  if state.replay_mode then return state, {} end
  local run_id = msg.run_id
  local id = msg.id
  if type(run_id) ~= "string" or type(id) ~= "string" or id == "" then return state, {} end
  local now = tui.now_ms()
  return preview_state.lifecycle(run_panel.actor_idle(state, run_id, id, now),
    run_id, id, "idle", now, msg.completion), {}
end

local function handle_mag_actor_killed(msg, state)
  if state.replay_mode then return state, {} end
  local run_id = msg.run_id
  local id = msg.id
  if type(run_id) ~= "string" or type(id) ~= "string" or id == "" then return state, {} end
  local now = tui.now_ms()
  return preview_state.lifecycle(run_panel.actor_killed(state, run_id, id, now, msg.reason), run_id, id, msg.reason == "run_failed" and "failed" or "killed", now), {}
end

local function handle_mag_modification_rejected(msg, state)
  if state.replay_mode then return state, {} end
  local run_id = msg.run_id
  if type(run_id) ~= "string" then return state, {} end
  return run_panel.modification_rejected(state, run_id), {}
end

local function handle_mag_modification_noop(msg, state)
  if state.replay_mode then return state, {} end
  local run_id = msg.run_id
  if type(run_id) ~= "string" then return state, {} end
  return run_panel.modification_noop(state, run_id), {}
end

local function handle_mag_run_complete(msg, state)
  if state.replay_mode then return state, {} end
  local run_id = msg.run_id
  if type(run_id) ~= "string" then return state, {} end
  local now = tui.now_ms()
  local next = preview_state.finish_run(run_panel.mag_run_complete(state, run_id, "success", now), run_id, "done", now)
  return next, {}
end

-- A run that ended on an unhandled failure. Same linger→prune bookkeeping as
-- run_complete (without it a failed run lingers in the sidebar forever), but
-- marks the run failed so its members read red.
local function handle_mag_run_failed(msg, state)
  if state.replay_mode then return state, {} end
  local run_id = msg.run_id
  if type(run_id) ~= "string" then return state, {} end
  local now = tui.now_ms()
  local projected = preview_state.run_failure(state, run_id, msg, now)
  local next = preview_state.finish_run(run_panel.mag_run_failed(projected, run_id, "failed", now), run_id, "failed", now)
  return next, {}
end

-- The tool gate broadcasts `tool-gate.tool.invoke { id, from, name, args }`

local function handle_mouse_selection(msg, state)
  local text = msg.text or ""
  if #text > 0 then
    local now = tui.now_ms()
    tui.copy_to_clipboard(text)
    local toasts = {}
    for _, t in ipairs(state.toasts or {}) do toasts[#toasts + 1] = t end
    toasts[#toasts + 1] = {
      id            = "clipboard-" .. tostring(now),
      text          = string.format("copied %d chars", #text),
      level         = "info",
      started_at_ms = now,
      ttl_ms        = 4000,
    }
    return shallow_merge(state, { toasts = toasts }), {}
  end
  return state, {}
end

local function display_value(value)
  if type(value) == "string" then return value end
  if value == nil then return "" end
  local ok, encoded = pcall(nefor.json.encode, value)
  return ok and encoded or tostring(value)
end

-- Canonical failures carry structured errors ({code, message, detail}).
local function compaction_error_text(value)
  if type(value) == "string" then return value end
  if type(value) ~= "table" then return "Context compaction failed." end
  local normalized = error_value.normalize(value, "context_compaction_failed", "Context compaction failed.")
  local detail = normalized.detail
  if type(detail) == "table" and next(detail) == nil then detail = nil end
  return error_value.display({ code = normalized.code, message = normalized.message, detail = detail })
end

local function replace_pending_compaction(state, compaction, status)
  compaction = compaction or {}
  local entries = {}
  local replaced = false
  for i, entry in ipairs(state.entries or {}) do
    if not replaced and type(entry) == "table" and entry.kind == "compaction"
        and entry.status == "pending"
        and (entry.request_id == nil or entry.request_id == compaction.request_id) then
      entries[i] = Entry.compaction({
        submission_id = entry.submission_id,
        request_id = compaction.request_id,
        conversation_id = state.conversation_id,
        status = status,
        provider = compaction.provider,
        model = compaction.model,
        strategy = compaction.strategy,
        trigger = compaction.trigger,
        metadata = compaction.metadata,
        display_summary = status == "complete"
            and (compaction.display_summary or "Context compacted.")
          or compaction_error_text(compaction.error),
      })
      replaced = true
    else
      entries[i] = entry
    end
  end
  if replaced then return shallow_merge(state, { entries = entries }) end
  return transcript.push_entry(state, Entry.compaction({
    request_id = compaction.request_id,
    conversation_id = state.conversation_id,
    status = status,
    provider = compaction.provider,
    model = compaction.model,
    strategy = compaction.strategy,
    trigger = compaction.trigger,
    metadata = compaction.metadata,
    display_summary = status == "complete"
        and (compaction.display_summary or "Context compacted.")
      or compaction_error_text(compaction.error),
  }))
end

local function retain_optimistic_entries(state)
  local retained = {}
  for _, entry in ipairs(state.entries or {}) do
    local local_id = type(entry) == "table" and entry.local_id or nil
    local owns_user_echo = local_id ~= nil and local_id == state.pending_user_echo_id
    local owns_queue = local_id ~= nil and local_id == state.queued_entry_id
    local owns_compaction = type(entry) == "table"
        and entry.kind == "compaction" and entry.status == "pending"
    if owns_user_echo or owns_queue or owns_compaction then
      retained[#retained + 1] = entry
    end
  end
  return retained
end

local function settle_terminal_provider_round(state, terminal)
  terminal = type(terminal) == "table" and terminal or {}
  local entry_start = type(state.active_turn_entry_start) == "number"
      and state.active_turn_entry_start or (#(state.entries or {}) + 1)
  local function has_assistant_since(entries)
    for index = entry_start, #(entries or {}) do
      if entries[index].role == "assistant" then return true end
    end
    return false
  end

  local has_assistant = has_assistant_since(state.entries)
  -- A turn whose every assistant round was retracted has no answer to settle;
  -- synthesizing a metadata-only bubble next to the failure would read as two
  -- outcomes for one turn.
  local retracted_only = state.turn_discarded_assistant == true and not has_assistant
  local next_state = state
  if state.in_flight ~= nil
      or (not retracted_only and not has_assistant
        and (terminal.model ~= nil or terminal.duration_ms ~= nil)) then
    next_state = transcript.finalize_assistant(
      state, nil, terminal.model, terminal.duration_ms)
    has_assistant = has_assistant_since(next_state.entries)
  end
  if has_assistant then
    next_state = transcript.attach_latest_assistant_terminal(next_state, terminal)
  end
  return transcript.close_lead_unit(next_state)
end

local function apply_conversation_action(state, item, ordered_cold)
  if item.kind == "active_changed" then
    local entries = retain_optimistic_entries(state)
    return shallow_merge(state, {
      conversation_id = item.conversation_id,
      current_context_tokens = NIL_SENTINEL,
      entries = entries,
      in_flight = NIL_SENTINEL,
      active_turn_id = NIL_SENTINEL,
      active_turn_entry_start = NIL_SENTINEL,
      raw_selector = raw_selector.initial(),
      raw_tool_id = NIL_SENTINEL,
      pending_rewind = NIL_SENTINEL,
      rewind_notice = NIL_SENTINEL,
    })
  end
  if item.kind == "active_cleared" then
    return shallow_merge(state, {
      conversation_id = NIL_SENTINEL,
      current_context_tokens = NIL_SENTINEL,
      active_turn_id = NIL_SENTINEL,
      active_turn_entry_start = NIL_SENTINEL,
    })
  end
  if item.kind == "snapshot_reset" then
    state = close_and_flush_lead_unit(state)
    return shallow_merge(state, {
      entries = {},
      current_context_tokens = NIL_SENTINEL,
      raw_selector = raw_selector.initial(),
      raw_tool_id = NIL_SENTINEL,
    })
  end
  if item.kind == "rewind_cleared" then
    return shallow_merge(state, {
      input_value = "",
      rewind_notice = NIL_SENTINEL,
      pending_rewind = NIL_SENTINEL,
    })
  end
  if item.kind == "rewind_restored" then
    local pending = item.pending_edit or {}
    return shallow_merge(state, {
      input_value = type(pending.text) == "string" and pending.text or "",
      pending_rewind = NIL_SENTINEL,
      rewind_notice = "Rewound to before this prompt — edit and send to continue",
      pending = false,
      in_flight = NIL_SENTINEL,
      active_turn_id = NIL_SENTINEL,
      active_turn_entry_start = NIL_SENTINEL,
      queued_entry_id = NIL_SENTINEL,
      pending_user_echo_id = NIL_SENTINEL,
    })
  end
  if item.kind == "restore_open_boundary" then
    local first = #(state.entries or {}) + 1
    for index, entry in ipairs(state.entries or {}) do
      if entry.turn_id == item.turn_id then first = index; break end
    end
    return shallow_merge(state, { active_turn_id = item.turn_id, active_turn_entry_start = first })
  end
  if item.kind == "turn_started" then
    if state.active_turn_id == item.turn_id then
      return shallow_merge(state, { pending = true })
    end
    return shallow_merge(state, {
      active_turn_id = item.turn_id,
      active_turn_entry_start = #(state.entries or {}) + 1,
      pending = true,
      turn_discarded_assistant = NIL_SENTINEL,
    })
  end
  if item.kind == "message" then
    return select(1, handle_message(item, state))
  end
  if item.kind == "text_delta" then
    return transcript.append_assistant_delta(
      state, item.text, item.message_id, item.turn_id)
  end
  if item.kind == "reasoning_delta" then
    return transcript.append_reasoning_delta(
      state, item.text, item.message_id, item.turn_id)
  end
  if item.kind == "response_usage_restored" or item.kind == "response_usage_updated" then
    local observed = item.response_usage or {}
    local tokens = nil
    if observed.provider == state.provider and (observed.model == nil or observed.model == state.model) then
      tokens = context_usage.total(observed.latest_response_usage)
    elseif item.kind == "response_usage_updated" then
      return state
    end
    return shallow_merge(state, { current_context_tokens = tokens or NIL_SENTINEL })
  end
  if item.kind == "assistant_completed" then
    local terminal = item.terminal or {}
    local next_state = transcript.finalize_assistant(
      state, item.text, terminal.model, terminal.duration_ms,
      item.message_id, item.turn_id)
    if type(terminal.usage) == "table" then
      next_state = transcript.attach_latest_assistant_stats(
        next_state,
        terminal.usage.output_tokens or terminal.usage.completion_tokens,
        terminal.duration_ms)
    end
    local tokens = context_usage.total(terminal.latest_response_usage)
    if tokens ~= nil and terminal.provider == next_state.provider
        and (terminal.model == nil or terminal.model == next_state.model) then
      next_state = shallow_merge(next_state, { current_context_tokens = tokens })
    end
    return next_state
  end
  if item.kind == "message_discarded" then
    -- The conversation authority retracted a provisional provider round. Drop
    -- what streamed for it and remember that this turn produced no assistant
    -- content, so a terminal fact cannot synthesize an empty answer entry.
    return shallow_merge(
      transcript.discard_message(state, item.message_id),
      { turn_discarded_assistant = true })
  end
  if item.kind == "message_interrupted" then
    -- A saved message interruption does not settle a separate tool exchange.
    return transcript.close_lead_unit(state, ordered_cold)
  end
  if item.kind == "tool_started" then
    return select(1, handle_tool_start({
      id = item.exchange_id,
      name = item.name,
      input = item.arguments,
      turn_id = item.turn_id,
    }, state))
  end
  if item.kind == "tool_completed" then
    return select(1, handle_tool_end({
      id = item.exchange_id,
      output = item.output,
      error = item.error,
      completion_delivery = item.completion_delivery,
    }, state))
  end
  if item.kind == "retry_started" then
    local retry = item.retry or {}
    return select(1, handle_toast({
      id = retry.id,
      level = "warning",
      text = "Retrying: " .. display_value(retry.reason or "provider retry"),
      ttl_ms = 3500,
    }, state))
  end
  if item.kind == "turn_restored" then
    local terminal = item.terminal or {}
    local restored = transcript.attach_turn_terminal(state, item.turn_id, terminal)
    if item.status == "interrupted" then
      return transcript.push_entry(
        restored, Entry.system(display_value(terminal.reason or "interrupted")))
    end
    if item.status == "failed" then
      local message = terminal.error or terminal.message or "The conversation failed."
      return transcript.push_entry(
        restored, Entry.error("Conversation failed", display_value(message), true))
    end
    return restored
  end
  if item.kind == "turn_completed" then
    local terminal = item.terminal or {}
    local next_state = settle_terminal_provider_round(state, terminal)
    local usage = type(terminal.usage) == "table" and terminal.usage or {}
    local stats = shallow_merge(next_state.stats or {}, {
      model = terminal.model,
      last_turn_duration_ms = terminal.duration_ms,
      last_turn_input_tokens = usage.input_tokens or usage.prompt_tokens,
      last_turn_output_tokens = usage.output_tokens or usage.completion_tokens,
    })
    local patch = {
      stats = stats,
      active_turn_id = NIL_SENTINEL,
      active_turn_entry_start = NIL_SENTINEL,
      turn_discarded_assistant = NIL_SENTINEL,

    }
    return transcript.flush_graph_results_if_stable(shallow_merge(next_state, patch))
  end
  if item.kind == "turn_interrupted" then
    local terminal = item.terminal or {}
    local next_state = settle_terminal_provider_round(state, terminal)
    next_state = transcript.flush_graph_results(shallow_merge(next_state, {
      active_turn_id = NIL_SENTINEL,
      active_turn_entry_start = NIL_SENTINEL,
      turn_discarded_assistant = NIL_SENTINEL,
    }))
    return transcript.push_entry(
      next_state, Entry.system(display_value(terminal.reason or "interrupted")))
  end
  if item.kind == "turn_failed" or item.kind == "conversation_failed" then
    local terminal = item.terminal or {}
    local message = item.message or terminal.error or terminal.message or "The conversation failed."
    local next_state = settle_terminal_provider_round(state, terminal)
    next_state = transcript.flush_graph_results(shallow_merge(next_state, {
      active_turn_id = NIL_SENTINEL,
      active_turn_entry_start = NIL_SENTINEL,
      turn_discarded_assistant = NIL_SENTINEL,
    }))
    return transcript.push_entry(
      next_state, Entry.error("Conversation failed", display_value(message), true))
  end
  if item.kind == "conversation_interrupted" then
    return transcript.flush_graph_results(shallow_merge(
      transcript.close_lead_unit(state), {
        active_turn_id = NIL_SENTINEL,
        active_turn_entry_start = NIL_SENTINEL,
      }))
  end
  if item.kind == "compaction_pending" then
    local compaction = item.compaction or {}
    local entries = {}
    for i, entry in ipairs(state.entries or {}) do
      if entry.kind == "compaction" and entry.status == "pending" then
        if entry.request_id == compaction.request_id then return state end
        if entry.request_id == nil then
          entries[i] = Entry.compaction({
            submission_id = entry.submission_id,
            request_id = compaction.request_id,
            conversation_id = state.conversation_id,
            status = "pending",
          })
          for j = i + 1, #(state.entries or {}) do entries[j] = state.entries[j] end
          return shallow_merge(state, { entries = entries })
        end
      end
      entries[i] = entry
    end
    return transcript.push_entry(state, Entry.compaction({
      request_id = compaction.request_id,
      conversation_id = state.conversation_id,
      status = "pending",
    }))
  end
  if item.kind == "compaction_completed" then
    return shallow_merge(replace_pending_compaction(state, item.compaction, "complete"), {
      current_context_tokens = NIL_SENTINEL,
    })
  end
  if item.kind == "compaction_failed" then
    return replace_pending_compaction(state, item.compaction, "failed")
  end
  return state
end

local function handle_rewind_rejected(msg, state)
  local pending = state.pending_rewind
  if type(pending) ~= "table" or msg.request_id ~= pending.request_id then
    return state, {}
  end
  return shallow_merge(state, {
    pending_rewind = NIL_SENTINEL,
    rewind_notice = NIL_SENTINEL,
    popup = {
      variant = "warning",
      title = "Rewind unavailable",
      body = msg.message or (msg.code == "stale_rewind_target"
          and "The conversation changed before this rewind could be applied."
        or "The selected prompt can no longer be rewound."),
    },
  }), {}
end

-- The lead loop refuses some /compact requests before the conversation
-- manager sees them. Its rejection names the request by the submission id
-- the TUI sent, and settles only that optimistic entry, live only.
local function handle_compaction_rejected(msg, state)
  local submission_id = msg.submission_id
  if state.replay_mode or msg._event_source ~= "engine"
      or type(submission_id) ~= "string" or submission_id == "" then
    return state, {}
  end
  local entries = {}
  local settled = false
  for i, entry in ipairs(state.entries or {}) do
    if not settled and type(entry) == "table" and entry.kind == "compaction"
        and entry.status == "pending" and entry.submission_id == submission_id then
      entries[i] = Entry.compaction({
        submission_id = submission_id,
        request_id = entry.request_id,
        conversation_id = entry.conversation_id or state.conversation_id,
        status = "failed",
        provider = msg.provider,
        model = msg.model,
        trigger = msg.trigger or entry.trigger,
        display_summary = compaction_error_text(msg.message),
      })
      settled = true
    else
      entries[i] = entry
    end
  end
  if not settled then return state, {} end
  return shallow_merge(state, { entries = entries }), {}
end

local function present_conversation(state, projection_state, actions, ordered_cold)
  local next_state = shallow_merge(state, { conversation_projection = projection_state })
  for _, item in ipairs(actions) do
    next_state = apply_conversation_action(next_state, item, ordered_cold)
  end
  return next_state
end

function M.present_cold_terminal_runs(state, rows)
  return run_panel.restore_terminal(state, rows, tui.now_ms())
end

function M.present_cold_conversation(state, projection_state)
  return interrupt_restored_compactions(
    present_conversation(state, projection_state, conversation_projection.present_cold(projection_state)))
end

function M.fold_cold_transcript(state, msg)
  if msg.kind == chat_protocol.graph_result_appended.kind then
    return (handle_graph_result_append(msg, state))
  end
  local projection_state, actions = conversation_projection.fold_cold_ordered(state.conversation_projection, msg)
  return present_conversation(state, projection_state, actions, true)
end

function M.present_cold_transcript(state, staged)
  -- The saved prefix can end during a turn. Flush visible blocks without
  -- fabricating a terminal event or making an old turn active again.
  staged = transcript.flush_graph_results(staged)
  local entries = {}
  for i, entry in ipairs(staged.entries) do
    if entry.reasoning and entry.reasoning.streaming then entry = Entry.finalize_reasoning(entry) end
    if entry.kind == "tool_call" and entry.output == nil then entry = Entry.mark_historical_unsettled(entry) end
    entries[i] = entry.streaming and Entry.finalize(entry) or entry
  end
  return interrupt_restored_compactions(shallow_merge(state, {
    entries = entries,
    conversation_id = staged.conversation_id or NIL_SENTINEL,
    conversation_projection = staged.conversation_projection,
    raw_selector = staged.raw_selector or raw_selector.initial(),
    current_context_tokens = staged.current_context_tokens or NIL_SENTINEL,
    pending = false, in_flight = NIL_SENTINEL, active_turn_id = NIL_SENTINEL,
    active_turn_entry_start = NIL_SENTINEL, turn_started_at = NIL_SENTINEL,
  }))
end

local function handle_conversation_event(msg, state)
  if msg.session_id ~= nil and state.session_id ~= nil
      and msg.session_id ~= state.session_id then return state, {} end
  local projection_state, actions = conversation_projection.reduce(
    state.conversation_projection, msg)
  return present_conversation(state, projection_state, actions), {}
end

-- ── dispatch table ────────────────────────────────────────────────────

local default_handlers = {
  ["input.changed"]               = handle_input_changed,
  ["key.ctrl_c"]                  = handle_ctrl_c,
  [chat_protocol.exit_timeout.kind] = handle_exit_timeout,
  ["key.ctrl_d"]                  = exit_effects,
  ["key.ctrl_b"]                  = handle_toggle_sidebar,
  ["key.tab"]                     = handle_focus_cycle,
  ["key.shift_tab"]               = handle_focus_cycle,
  ["key.ctrl_o"]                  = handle_toggle_expand,
  ["key.ctrl_r"]                  = handle_toggle_tool_raw,
  ["key.?"]                       = handle_help_key,
  ["key.shift_?"]                 = handle_help_key,
  ["key.escape"]                  = handle_escape,
  [chat_protocol.escape_timeout.kind] = handle_escape_timeout,
  [session_protocol.transition_failed.kind] = handle_transition_failed,
  [session_protocol.resume_loading.kind] = handle_resume_loading,
  [session_protocol.replay_start.kind] = handle_replay_start,
  [session_protocol.replay_progress.kind] = handle_replay_progress,
  [session_protocol.replay_end.kind] = handle_replay_end,
  [session_protocol.resume_ended.kind] = handle_resume_done,
  [chat_protocol.error_appended.kind] = handle_error_append,
  [agentic_loop_protocol.request_completed.kind] = handle_request_completed,
  [actor_protocol.handler_failed.kind] = handle_actor_failure,
  [chat_protocol.instruction_notice.kind]     = handle_instruction_notice,
  [chat_protocol.submitted.kind]           = handle_chat_submit,
  [conversation_protocol.tool_result_reply.kind] = inspector_results.reply,
  [inspector_results.timeout_kind] = inspector_results.timeout,
  [conversation_protocol.active_changed.kind] = handle_conversation_event,
  [conversation_protocol.fact_recorded.kind] = handle_conversation_event,
  [conversation_protocol.projection_delta.kind] = handle_conversation_event,
  [conversation_protocol.snapshot.kind]       = handle_conversation_event,
  [conversation_protocol.rewind_rejected.kind] = handle_rewind_rejected,
  [provider_protocol.context_usage.kind] = handle_context_usage,
  [conversation_protocol.usage_snapshot.kind] = handle_usage_values,
  [conversation_protocol.usage_update.kind]   = handle_usage_values,
  [conversation_protocol.usage_query_unavailable.kind] = handle_usage_unavailable,
  [conversation_protocol.usage_query_rejected.kind] = handle_usage_error,
  [conversation_protocol.usage_publish_rejected.kind] = handle_usage_error,
  [tool_protocol.registered.kind]               = handle_tool_register,
  [chat_protocol.graph_result_appended.kind] = handle_graph_result_append,
  [chat_protocol.popup.kind] = handle_popup,
  [chat_protocol.toast.kind] = handle_toast,
  [chat_protocol.compaction_failed.kind] = handle_compaction_rejected,
  [session_protocol.model_selection_ack.kind] = handle_model_set_ack,
  [session_protocol.model_selection_failed.kind] = handle_model_set_failed,
  [session_protocol.reasoning_selection_ack.kind] = handle_reasoning_set_ack,
  [chat_protocol.models_listed.kind] = handle_models_listed,
  [chat_protocol.auth_status.kind] = handle_auth_status,
  [approval_protocol.permission_requested.kind] = handle_tool_popup_request,
  [approval_protocol.permission_closed.kind] = handle_tool_permission_closed,
  [tool_protocol.mode_changed.kind]      = handle_gate_mode_changed,
  [graph_protocol.run_started.kind] = handle_mag_run_started,
  [graph_protocol.nodes_declared.kind] = handle_mag_nodes_declared,
  [graph_protocol.arrival.kind] = handle_mag_arrival,
  [graph_protocol.arrival_artifact.kind] = handle_mag_arrival_artifact,
  [graph_protocol.firing.kind] = handle_mag_firing,
  [graph_protocol.diagnostic.kind] = handle_mag_diagnostic,
  [graph_protocol.actor_spawned.kind] = handle_mag_actor_spawned,
  [graph_protocol.actor_ready.kind] = handle_mag_actor_ready,
  [graph_protocol.actor_busy.kind] = handle_mag_actor_busy,
  [graph_protocol.actor_idle.kind] = handle_mag_actor_idle,
  [graph_protocol.actor_killed.kind] = handle_mag_actor_killed,
  [graph_protocol.modification_rejected.kind] = handle_mag_modification_rejected,
  [graph_protocol.modification_noop.kind] = handle_mag_modification_noop,
  [graph_protocol.run_complete.kind] = handle_mag_run_complete,
  [graph_protocol.run_failed.kind] = handle_mag_run_failed,
  ["mouse.selection"]             = handle_mouse_selection,
}

-- ── key / popup / scroll routing (fall-through for non-dispatched) ────

local function route_keys_and_popups(msg, state)
  local kind = msg.kind or ""

  if state.popup and state.popup.variant == "terminate_workflow" then
    if kind == "key.escape" or kind == "key.n" or kind == "key.N"
        or kind == "key.q" or kind == "key.Q" then
      return shallow_merge(state, { popup = NIL_SENTINEL }), {}
    end
    if kind == "key.enter" or kind == "key.y" or kind == "key.Y" then
      local p = state.popup
      local next_state = shallow_merge(state, { popup = NIL_SENTINEL })
      return apply_control_decisions(workflow_controls.confirm_termination(next_state, p))
    end
    return state, {}
  end

  -- Info / warning / error popups are dismiss-only and accept Esc,
  -- Enter, or Q.
  if state.popup
     and (state.popup.variant == "info"
       or state.popup.variant == "warning"
       or state.popup.variant == "error")
     and (kind == "key.escape" or kind == "key.enter"
       or kind == "key.q" or kind == "key.Q") then
    return shallow_merge(state, { popup = NIL_SENTINEL }), {}
  end

  -- Node inspector interaction is limited to dismiss, scroll, and the shared
  -- detail toggle. Keeping Ctrl+O aligned with lead chat makes
  -- full reasoning/tool payloads deliberately accessible without making
  -- debug-shaped output the default.
  if state.popup and state.popup.variant == "node_inspector"
      and kind == "key.ctrl_o" then
    return handle_toggle_expand(msg, state)
  end
  if state.popup and state.popup.variant == "node_inspector"
     and (kind == "key.q" or kind == "key.Q") then
    return shallow_merge(state, { popup = NIL_SENTINEL }), {}
  end

  -- Tool permission popup keys.
  if state.popup and state.popup.variant == "tool_permission" then
    if kind == "key.a" or kind == "key.A" or kind == "key.enter" then
      return resolve_permission(state, true)
    end
    if kind == "key.d" or kind == "key.D" then
      return resolve_permission(state, false)
    end
  end

  -- Rewind picker. Space is the only commit key; Esc is handled before this
  -- router and closes the popup without changing canonical history.
  if state.popup and state.popup.variant == "rewind_picker"
      and kind:sub(1, 4) == "key." then
    local p = state.popup
    local rows = p.prompts or {}
    if kind == "key.space" then
      local selected = rows[p.cursor or #rows]
      if selected == nil then return state, {} end
      local request_id = "chat-rewind-" .. require("core.envelope").uuid_lite()
      return shallow_merge(state, {
        popup = NIL_SENTINEL,
        last_esc_ms = NIL_SENTINEL,
        escape_token = NIL_SENTINEL,
        escape_count = NIL_SENTINEL,
        pending_rewind = { request_id = request_id, conversation_id = state.conversation_id },
        rewind_notice = "Rewinding…",
      }), {
        { kind = "send_to", target = "engine", body = conversation_protocol.rewind_request {
          request_id = request_id,
          conversation_id = state.conversation_id,
          message_id = selected.message_id,
          expected_head = p.expected_head or {},
        } },
      }
    end
    local result = W.picker.handle({
      state = { cursor = p.cursor or math.max(1, #rows) },
      entries = function() return rows end,
      show_search = false,
    }, msg)
    if result ~= nil then
      return shallow_merge(state, { popup = shallow_merge(p, result.state) }), {}
    end
    return state, {}
  end

  -- Model picker popup.
  if state.popup and state.popup.variant == "model_picker"
     and kind:sub(1, 4) == "key." then
    local p = state.popup
    local flat_rows = popups.model_picker_rows(p)
    local result = W.picker.handle({
      state   = { cursor = p.cursor or 1, query = p.query or "" },
      entries = function() return flat_rows end,
      filter  = function(entries, _q) return entries end,
    }, msg)
    if result ~= nil then
      if result.selected ~= nil then
        return model_selection.request(
          shallow_merge(state, { popup = NIL_SENTINEL }),
          result.selected.provider, result.selected.model)
      end
      local next_popup = shallow_merge(p, result.state)
      if result.state.cursor ~= nil then
        local next_rows = popups.model_picker_rows(next_popup)
        local row = next_rows[result.state.cursor]
        if row ~= nil then
          tui.scroll_reveal("popup_model_picker", row.visual_start, row.visual_end)
        end
      end
      return shallow_merge(state, {
        popup = next_popup,
      }), {}
    end
  end

  -- Login/logout picker.
  if state.popup and state.popup.variant == "login_picker"
     and kind:sub(1, 4) == "key." then
    local p = state.popup
    local rows = p.providers or {}
    local result = W.picker.handle({
      state       = { cursor = p.cursor or 1 },
      entries     = function() return rows end,
      show_search = false,
    }, msg)
    if result ~= nil then
      if result.selected ~= nil and result.selected.name then
        local mode = p.mode or "login"
        return shallow_merge(state, { popup = NIL_SENTINEL }), {
          { kind = "send_to", target = "engine",
            body = {
              kind     = "chat." .. mode .. "_requested",
              provider = result.selected.name,
            } },
        }
      end
      return shallow_merge(state, {
        popup = shallow_merge(p, result.state),
      }), {}
    end
    return state, {}
  end

  -- Session picker.
  if state.popup and state.popup.variant == "session_picker"
     and kind:sub(1, 4) == "key." then
    local p = state.popup
    local rows = p.sessions or {}
    local result = W.picker.handle({
      state       = { cursor = p.cursor or 1 },
      entries     = function() return rows end,
      show_search = false,
    }, msg)
    if result ~= nil then
      if result.selected ~= nil and result.selected.id then
        return request_session_resume(state, result.selected.id)
      end
      return shallow_merge(state, {
        popup = shallow_merge(p, result.state),
      }), {}
    end
    return state, {}
  end

  -- Slash and @-path autocomplete keys (when completion popup open).
  if state.completion ~= nil then
    local result = W.prompt.handle(prompt_widget_opts(state), msg)
    if result ~= nil then
      return fold_prompt_patch(state, result.state or {}), {}
    end
  end

  -- Sidebar pane focus (popups above win the keyboard first). Keys split
  -- by concern: Enter = STRUCTURE (fold/unfold a group row only; a no-op
  -- on leaf and run-header rows), Space = OBSERVATION (toggle the row's
  -- observability view uniformly — a leaf's own timeline, a group's merged
  -- member timeline, a run-header's whole-run merged timeline). Up/Down
  -- move the cursor over the row model (folded members are not rows, so
  -- the cursor skips them by construction).
  if state.focus == "sidebar" and state.popup == nil then
    local now = tui.now_ms()
    if kind == "key.x" or kind == "key.X" then
      if kind == "key.X" then
        return shallow_merge(state, {
          popup = { variant = "terminate_workflow", scope = "all" },
        }), {}
      end
      local rows = run_panel.row_model(state, now)
      local row = rows[run_panel.clamp_cursor(state.sidebar_cursor, #rows)]
      if row == nil then return state, {} end
      local run = (state.runs or {})[row.run_id]
      if not run or run.completed_at_ms ~= nil then return state, {} end
      local turn_id
      if run.principal == "lead" then
        turn_id = state.active_turn_id
        if turn_id == nil then return state, {} end
      end
      return shallow_merge(state, {
        popup = {
          variant = "terminate_workflow",
          scope = "one",
          run_id = row.run_id,
          turn_id = turn_id,
          label = run.run_name or row.run_id,
        },
      }), {}
    end
    if kind == "key.up" or kind == "key.down" then
      local rows = run_panel.row_model(state, now)
      if #rows == 0 then return state, {} end
      local cur = run_panel.clamp_cursor(state.sidebar_cursor, #rows)
      -- Wheel scrolling is passive: it moves only the viewport. On the next
      -- navigation key, resume from the nearest visible row rather than
      -- snapping the viewport back to an off-screen cursor.
      local pos = tui.scroll_position("sidebar")
      local viewport_start = pos.offset
      local viewport_end = pos.offset + pos.viewport_size
      local selected = rows[cur]
      if selected.visual_end <= viewport_start then
        for i, row in ipairs(rows) do
          if row.visual_end > viewport_start then cur = i break end
        end
      elseif selected.visual_start >= viewport_end then
        for i = #rows, 1, -1 do
          if rows[i].visual_start < viewport_end then cur = i break end
        end
      end
      cur = cur + ((kind == "key.down") and 1 or -1)
      if cur < 1 then cur = 1 elseif cur > #rows then cur = #rows end
      local row = rows[cur]
      tui.scroll_reveal("sidebar", row.visual_start, row.visual_end)
      return shallow_merge(state, { sidebar_cursor = cur }), {}
    end
    if kind == "key.home" or kind == "key.end" then
      local rows = run_panel.row_model(state, now)
      if #rows == 0 then return state, {} end
      local cur = (kind == "key.home") and 1 or #rows
      local row = rows[cur]
      if kind == "key.home" then
        tui.scroll_to("sidebar", 0)
      else
        tui.scroll_into_view("sidebar")
      end
      tui.scroll_reveal("sidebar", row.visual_start, row.visual_end)
      return shallow_merge(state, { sidebar_cursor = cur }), {}
    end
    if kind == "key.pageup" or kind == "key.pagedown" then
      local rows = run_panel.row_model(state, now)
      if #rows == 0 then return state, {} end
      local cur = run_panel.clamp_cursor(state.sidebar_cursor, #rows)
      cur = cur + ((kind == "key.pagedown") and 10 or -10)
      if cur < 1 then cur = 1 elseif cur > #rows then cur = #rows end
      local row = rows[cur]
      tui.scroll_reveal("sidebar", row.visual_start, row.visual_end)
      return shallow_merge(state, { sidebar_cursor = cur }), {}
    end
    if kind == "key.enter" then
      local rows = run_panel.row_model(state, now)
      local row = rows[run_panel.clamp_cursor(state.sidebar_cursor, #rows)]
      if row ~= nil and row.kind == "logical_node" then
        return run_panel.toggle_fold(state, row.run_id, row.logical_node.key), {}
      end
      -- Leaf and run-header Enter are no-ops: view-opening moved to Space.
      return state, {}
    end
    if kind == "key.space" then
      local rows = run_panel.row_model(state, now)
      local row = rows[run_panel.clamp_cursor(state.sidebar_cursor, #rows)]
      if row == nil then
        local run_id = run_panel.recent_completed(state.runs, now)
        if run_id == nil then return state, {} end
        return shallow_merge(state, {
          popup = { variant = "node_inspector", run_id = run_id,
            whole_run = true, completed_archive = true },
        }), {}
      end
      if row.kind == "logical_node" then
        local actor_ids = {}
        for _, member in ipairs(row.logical_node.members) do
          actor_ids[#actor_ids + 1] = member.id
        end
        return shallow_merge(state, {
          popup = { variant = "node_inspector", run_id = row.run_id,
            node_path = row.logical_node.path, actor_ids = actor_ids },
        }), {}
      elseif row.kind == "run_header" then
        -- Run-header Space observes the WHOLE run merged (every actor
        -- under it) — the natural "observe this run" verb, more useful
        -- than a no-op.
        return shallow_merge(state, {
          popup = { variant = "node_inspector", run_id = row.run_id, whole_run = true },
        }), {}
      end
      return state, {}
    end
  end

  -- Scroll keys.
  local function active_scroll_key()
    if state.popup then return popups.scroll_key(state.popup.variant) end
    return nil
  end

  local function route_scroll(delta_or_fn)
    local target = active_scroll_key() or "transcript"
    delta_or_fn(target)
  end

  if kind == "key.pageup" then
    route_scroll(function(k) tui.scroll_by(k, -10) end)
    return state, {}
  end
  if kind == "key.pagedown" then
    route_scroll(function(k) tui.scroll_by(k, 10) end)
    return state, {}
  end
  if kind == "key.up" or kind == "key.down" then
    if active_scroll_key() == nil then
      local result = W.prompt.handle(prompt_widget_opts(state), msg)
      if result ~= nil then
        return fold_prompt_patch(state, result.state or {}), {}
      end
    end
    local delta = (kind == "key.up") and -1 or 1
    route_scroll(function(k) tui.scroll_by(k, delta) end)
    return state, {}
  end
  if kind == "key.home" then
    route_scroll(function(k) tui.scroll_to(k, 0) end)
    return state, {}
  end
  if kind == "key.end" then
    route_scroll(function(k) tui.scroll_into_view(k) end)
    if state.popup and state.popup.variant == "node_inspector" and state.popup.unseen then
      return shallow_merge(state, { popup = shallow_merge(state.popup, { unseen = false }) }), {}
    end
    return state, {}
  end

  return state, {}
end

-- ── main entry point ──────────────────────────────────────────────────

local function reduce(msg, state, handlers, manager_preview)
  state = prune_expired(state)
  local kind = msg.kind or ""
  local user_action = kind:sub(1, 4) == "key."
    or kind:sub(1, 6) == "input."
    or kind:sub(1, 6) == "mouse."
  if user_action and kind ~= "key.ctrl_c" then
    state = exit_controls.reset(state)
  end
  log.log("update", "dispatch kind=%s", kind)
  local handler = handlers[kind]
  local next_state, effects
  if handler then
    next_state, effects = handler(msg, state)
  else
    local observed = state
    if not state.replay_mode then
      observed = preview_state.observe_capability(state, msg, tui.now_ms(), manager_preview)
    end
    if observed ~= state then
      local invocation = msg.invocation
      local correlation = type(invocation) == "table" and invocation.capability_id
        or msg.request_id or msg.id
      local owner = (observed.capability_owners or {})[correlation]
      if owner then
        next_state, effects = finish_projection_update(state, observed,
          { run_id = owner.run_id, id = owner.actor_id })
      else next_state, effects = observed, {} end
    else next_state, effects = route_keys_and_popups(msg, state) end
  end
  -- Model and geometry can change without a navigation key (actor events,
  -- folds, linger pruning). Keep the focused selection valid and visible.
  -- Mouse wheel events bypass Lua dispatch, so this does not fight passive
  -- viewport scrolling; the next keyboard event deliberately resumes from
  -- the nearest visible row in route_keys_and_popups.
  if next_state.focus == "sidebar" then
    local start, finish, cursor = run_panel.selected_visual_range(next_state, tui.now_ms())
    if cursor ~= (next_state.sidebar_cursor or 1) then
      next_state = shallow_merge(next_state, { sidebar_cursor = cursor })
    end
    local model_changed = kind:match("^mag%.") ~= nil or kind == "key.enter"
      or state.focus ~= next_state.focus
    if start ~= nil and model_changed then
      tui.scroll_reveal("sidebar", start, finish)
    end
  end
  next_state = inspector_results.reconcile(state, next_state, effects, msg)
  return transcript.flush_graph_results_if_stable(next_state), effects
end

function M.build(options)
  options = options or {}
  local groups = {
    dispatch.group("chat controller", M.default_handlers(options.usage_policy)),
  }
  for _, group in ipairs(options.handler_groups or {}) do
    groups[#groups + 1] = group
  end
  local handlers = dispatch.combine(groups, {
    duplicate = options.duplicate_handlers or "error",
  })
  return function(msg, state)
    return reduce(msg, state, handlers, options.manager_preview)
  end
end

function M.default_handlers(usage_policy)
  local account_ids = {}
  for _, usage_id in ipairs((usage_policy or {}).account_ids or {}) do
    account_ids[usage_id] = true
  end
  local copy = {}
  for kind, handler in pairs(default_handlers) do copy[kind] = handler end
  copy[session_protocol.session_end.kind] = function(msg, state)
    return handle_session_end(msg, state, account_ids)
  end
  copy[session_protocol.session_start.kind] = function(msg, state)
    return handle_session_start(msg, state, account_ids)
  end
  return copy
end

function M.stop_turn(state)
  if not state.active_turn_id then return state, {} end
  return apply_control_decisions(workflow_controls.hard_stop_lead(state, state.active_turn_id))
end

M.lifecycle_context = {
  exit = exit_effects,
  begin_session_transition = begin_session_transition,
  request_session_resume = request_session_resume,
}

return M
