local root = assert(arg[1])
package.path = root .. '/examples/nefor-agent/?.lua;' .. root .. '/lua/?.lua;' .. root .. '/lua/?/init.lua;' .. package.path
local now = 0
nefor = { json = { mark_array = function(value) return value end, encode = function() return '{}' end,
    decode = function(text) assert(text == 'null'); return {} end },
  engine = { now = function() return ('2026-01-01T00:00:00.%03dZ'):format(now) end } }
local history = require('frontend.chat.history')
history.load = function() return {} end
history.persist = function() end
local terminal_chat = require('frontend.terminal_chat')
local sessions = require('nefor.session_protocol')
local chat = require('nefor.chat_protocol')
local conversation = require('nefor.conversation_protocol')
local approval = require('nefor.approval_protocol')
local warning = require('frontend.chat.quit').WARNING_TEXT

local function surface(opening)
  local spec = terminal_chat.new({}, opening)
  local state = spec.initial_state
  local function event(message, source)
    local effects
    if source then message._event_source = source end
    state, effects = spec.update(state, message, not source)
    return state, effects
  end
  return event, function() return state end, function() return spec.view(state) end
end

local function fresh_instances_do_not_share_mutable_state()
  local opening = { operation = 'resume', session_id = 'saved', request_id = 'request' }
  local _, current_first = surface(opening)
  local _, current_second = surface()
  local first, second = current_first(), current_second()
  assert(first.opening == opening and second.opening == nil)

  first.entries[1] = { kind = 'notice' }
  first.runs.example = {}
  first.conversation_projection.facts.conversations.example = {}
  first.raw_selector.next_number = 2
  assert(#second.entries == 0 and next(second.runs) == nil)
  assert(next(second.conversation_projection.facts.conversations) == nil)
  assert(second.raw_selector.next_number == 1)
end

local function contains(widget, text)
  if type(widget.content) == 'string' and widget.content:find(text, 1, true) then return true end
  if widget.child and contains(widget.child, text) then return true end
  for _, child in ipairs(widget.children or {}) do
    if contains(child, text) then return true end
  end
  return false
end

-- An actor of the config writes these by hand. The screen must go on.
local function what_an_actor_of_the_config_says_is_shown()
  local event, _, view = surface()
  event(sessions.session_start { session_id = 'active', producer_id = 'recorder' }, 'sessions')
  local failure = { code = 'no_space', message = 'disk full' }
  event(chat.error_appended { title = 'Backup', message = failure }, 'agentic-loop')
  assert(contains(view(), 'no_space: disk full'))
  event(chat.toast { text = failure }, 'agentic-loop')
  assert(contains(view(), 'no_space: disk full'))
  event(chat.popup { level = 'warn', message = failure }, 'agentic-loop')
  assert(contains(view(), 'warning'))
  event(chat.popup { level = 'loud', message = 'odd' }, 'agentic-loop')
  assert(contains(view(), 'info'))
  event { kind = 'key.escape' }
  -- With what a message has to say left out, there is still something to draw.
  for _, body in ipairs {
    chat.error_appended {}, chat.popup {}, chat.toast { level = 'loud' }, chat.graph_result_appended { run_id = 'r' },
    approval.permission_requested { id = 'p' },
  } do
    event(body, 'agentic-loop')
    assert(view(), body.kind)
  end
end

-- A mistake in how an entry is drawn costs that entry, not the screen. It is
-- reported once, and without anyone to report to it is raised.
local function an_entry_that_cannot_be_drawn_says_so_in_its_place()
  local spec = terminal_chat.new {}
  local state = spec.update(spec.initial_state, sessions.session_start { session_id = 'active', producer_id = 'recorder' })
  state = spec.update(state, chat.error_appended { title = 'before', message = 'fine' })
  state.entries[2] = { role = 'system', kind = 'error', title = {}, message = 'broken' }
  state = spec.update(state, chat.error_appended { title = 'after', message = 'fine too' })
  assert(not pcall(spec.view, state))
  local reported = {}
  local function view() return spec.view(state, function(reason) reported[#reported + 1] = reason end) end
  local screen = view()
  assert(contains(screen, 'before') and contains(screen, 'after') and contains(screen, "couldn't draw this entry: "))
  view()
  assert(#reported == 1 and reported[1]:find('entries.lua', 1, true))
end

local function a_tool_call_shows_once_its_tool_is_known_however_that_describes_itself()
  local event, current, view = surface()
  event(sessions.session_start { session_id = 'active', producer_id = 'recorder' }, 'sessions')
  event({ kind = 'tool.register', tools = { { name = 'own-tool', display = { compact = 'wrong' } } } }, 'gate')
  event(conversation.active_changed { conversation_id = 'c', sequence = 1 }, 'conversation-manager')
  local function change(kind, exchange)
    event(conversation.projection_delta { conversation_id = 'c', change = { kind = kind, exchange = exchange } },
      'conversation-manager')
  end
  change('tool_exchange_started', { id = 'e' })
  assert(#current().entries == 0)
  change('tool_call_completed', { id = 'e', name = 'own-tool', arguments = { path = 'x' } })
  assert(#current().entries == 1 and contains(view(), 'own-tool'))
end

local function slash_compact_settles_pending_entry_when_the_loop_refuses_it()
  local event, current = surface()
  event(sessions.session_start { session_id = 'active', producer_id = 'recorder' }, 'sessions')
  local function compact()
    local state, effects = event { kind = 'input.submit', value = '/compact' }
    local body = assert(effects[1].body)
    assert(#effects == 1 and body.kind == chat.compaction_requested.kind and body.trigger == 'manual')
    local entry = state.entries[#state.entries]
    assert(entry.kind == 'compaction' and entry.status == 'pending' and entry.submission_id == body.submission_id)
    return entry
  end
  local function refuse(id, reason)
    local state, effects = event(chat.compaction_failed { submission_id = id, message = reason, trigger = 'manual' }, 'agentic-loop')
    assert(#effects == 0)
    return state
  end
  local first = compact()
  local second = compact()
  assert(first.submission_id ~= second.submission_id)
  local before = current()
  assert(refuse('other-request', 'nothing to compact') == before)
  local after = refuse(second.submission_id, 'already in progress')
  assert(after.entries[1] == first and after.entries[2].status == 'failed')
  assert(after.entries[2].display_summary == 'already in progress')
  local settled = refuse(first.submission_id, 'nothing to compact')
  assert(#settled.entries == 2 and settled.entries[1].status == 'failed')
  assert(settled.entries[1].display_summary == 'nothing to compact' and settled.entries[2] == after.entries[2])
end

local function reopened_pending_compaction_without_terminal_is_not_in_progress()
  local event = surface { operation = 'resume', session_id = 'saved', request_id = 'request' }
  event(sessions.session_start { session_id = 'saved', from_resume = true }, 'sessions')
  local store = require('libs.conversation-manager').new()
  local function record(fact)
    fact.conversation_id = 'lead'
    local folded, failure, _, recorded = store:append(fact)
    assert(folded, failure and failure.code)
    local state, effects = event(conversation.fact_recorded { event = recorded, session_id = 'saved' },
      'conversation-manager')
    assert(#state.entries == 0 and #effects == 0)
  end
  record { kind = 'created', event_id = 'created', provenance = { surface = 'lead' } }
  record { kind = 'active_selected', event_id = 'selected' }
  record { kind = 'context_compaction_requested', event_id = 'requested', request_id = 'old-compact',
    trigger = 'manual', provider = 'mock', model = 'mock-model', epoch_id = 'created',
    history_id = '', history_cutoff = 0, context_watermark = 2 }
  local state, effects = event(sessions.resume_ended { session_id = 'saved', resume_id = 'import' }, 'sessions')
  assert(#effects == 0 and not state.opening and #state.entries == 1)
  local entry = state.entries[1]
  assert(entry.kind == 'compaction' and entry.request_id == 'old-compact')
  -- The conversation reader settles what the old process left, in place.
  local requested = store:peek('lead').compactions[1]
  local folded, _, _, settled = store:append { kind = 'context_compaction_failed', event_id = 'abandoned',
    conversation_id = 'lead', request_id = requested.request_id, provider = 'mock', model = 'mock-model',
    epoch_id = requested.epoch_id, history_id = '', error = { code = 'compaction_interrupted', message = 'stopped early' } }
  state = event(conversation.projection_delta { conversation_id = 'lead', sequence = settled.sequence,
    change = require('libs.conversation-manager.projection').wire_change(folded, settled) }, 'conversation-manager')
  assert(#state.entries == 1 and state.entries[1].status == 'interrupted')
  assert(state.entries[1].display_summary:find('stopped early', 1, true))
end

local function retry_notice_ends_with_its_compaction()
  for _, terminal in ipairs({ 'context_compaction_completed', 'context_compaction_failed' }) do
    local event, current = surface()
    event(sessions.session_start { session_id = 'active', producer_id = 'recorder' }, 'sessions')
    event(conversation.active_changed { session_id = 'active', conversation_id = 'lead' }, 'conversation-manager')
    local function change(kind)
      event(conversation.projection_delta { session_id = 'active', conversation_id = 'lead',
        change = { kind = kind, compaction = { request_id = 'compact' } } }, 'conversation-manager')
    end
    change('context_compaction_pending')
    event(chat.toast { id = 'compact', text = 'Compaction retries in 4 s', ttl_ms = 60000 }, 'chatgpt')
    event(chat.toast { id = 'other', text = 'unrelated', ttl_ms = 60000 }, 'chatgpt')
    assert(#current().toasts == 2)
    change(terminal)
    local toasts = current().toasts
    assert(#toasts == 1 and toasts[1].id == 'other', terminal .. ' drops the notice')
  end
end

-- The model node, the conversation store and the chat, with only the provider
-- played by the test.
local function a_turn_waiting_to_retry()
  local event, current = surface()
  event(sessions.session_start { session_id = 'active', producer_id = 'recorder' }, 'sessions')
  local store = require('libs.conversation-manager').new()
  local projection = require('libs.conversation-manager.projection')
  local queue, request, receive = {}, nil, nil
  local function settle()
    while #queue > 0 do
      local body = table.remove(queue, 1)
      if body.kind == conversation.fact_append.kind then
        local folded, failure, _, recorded = store:append(body.fact)
        assert(folded, failure and failure.code)
        local id = recorded.conversation_id
        event(conversation.active_changed { session_id = 'active', conversation_id = id }, 'conversation-manager')
        event(conversation.projection_delta { session_id = 'active', conversation_id = id,
          sequence = recorded.sequence, change = projection.change(store:peek(id), recorded) }, 'conversation-manager')
        receive { kind = conversation.fact_recorded.kind, event = recorded }
      elseif body.kind == 'conversation.provider.invoke.request' then
        request = body
      end
    end
  end
  local node = require('nodes.model_prompt').new(function(body) queue[#queue + 1] = body end)
  receive = node
  local function send(body) receive(body); settle() end
  send { kind = 'graph.node.model_prompt', run_id = 'r', node_id = 'n', firing_id = 'f',
    context = { scope = 's' }, input = { constructor = 'Left', value = 'question' }, params = { system = '',
      provider = 'chatgpt', model = 'm', reasoning_effort = { present = false, value = '' }, tool_approval_policy = { constructor = 'ReadOnly' } } }
  local function report(name, fields)
    local body = { kind = 'conversation.provider.event', conversation_id = request.conversation_id,
      provider = 'chatgpt', request_id = request.request_id, event = name }
    for key, value in pairs(fields) do body[key] = value end
    send(body)
  end
  event(chat.toast { id = 'other', text = 'unrelated', ttl_ms = 60000 }, 'agentic-loop')
  event(chat.toast { id = request.request_id, text = 'the provider\'s own report', ttl_ms = 60000 }, 'chatgpt')
  report('retry_decision', { retry = true, attempt = 1, delay_ms = 30000,
    failure_message = 'HTTP 503 Service Unavailable', error = 'HTTP 503 Service Unavailable: secret upstream text' })
  local toasts = current().toasts
  assert(#toasts == 2, 'one notice per retrying request')
  assert(toasts[2].text == 'Retrying in 30 s: HTTP 503 Service Unavailable', toasts[2].text)
  assert(toasts[2].ttl_ms > 30000)
  return current, send, report
end

local function retry_notice_ends_with_its_turn()
  local current, send = a_turn_waiting_to_retry()
  send { kind = 'graph.node.cancel', run_id = 'r', node_id = 'n', reason = 'interrupt' }
  assert(#current().toasts == 1 and current().toasts[1].id == 'other', 'a cancel during the wait drops the notice')

  local finished, _, report = a_turn_waiting_to_retry()
  report('completed', { text = 'answer' })
  assert(#finished().toasts == 1 and finished().toasts[1].id == 'other', 'an answer drops the notice')
end

local function double_ctrl_c_exits_consistently_across_chat_contexts()
  local contexts = {
    idle = function() end,
    active = function(event) assert(event { kind = 'input.submit', value = 'working' }.awaiting_answer) end,
    focused_input = function(event) assert(event { kind = 'input.change', value = 'draft' }.input_value == 'draft') end,
    popup = function(event) assert(event { kind = 'input.submit', value = '/help' }.popup.variant == 'help') end,
  }
  for name, setup in pairs(contexts) do
    local event, _, view = surface()
    event(sessions.session_start { session_id = 'active', producer_id = 'recorder' }, 'sessions')
    setup(event)
    now = 0
    local state, effects = event { kind = 'key.ctrl_c' }
    assert(#effects == 1 and effects[1].kind == 'dispatch_after', name)
    now = 250
    assert(state.exit_token and contains(view(), warning), name)
    state, effects = event { kind = 'key.ctrl_c' }
    assert(#effects == 2 and effects[1].kind == 'publish' and effects[1].body.kind == chat.interrupt_all.kind
      and effects[2].kind == 'exit' and not state.exit_token, name)
  end
end

local function help_lists_key_bindings_and_slash_commands()
  local event, _, view = surface()
  event(sessions.session_start { session_id = 'active', producer_id = 'recorder' }, 'sessions')
  assert(event { kind = 'key.?' }.popup.variant == 'help')
  local screen = view()
  for _, row in ipairs { 'Ctrl+B       toggle sidebar', 'Esc Esc Esc', '(sidebar)', 'x/X terminate one/all',
      'Home / End   jump to top / bottom', '/compact' } do
    assert(contains(screen, row), row)
  end
end

fresh_instances_do_not_share_mutable_state()
what_an_actor_of_the_config_says_is_shown()
an_entry_that_cannot_be_drawn_says_so_in_its_place()
a_tool_call_shows_once_its_tool_is_known_however_that_describes_itself()
slash_compact_settles_pending_entry_when_the_loop_refuses_it()
reopened_pending_compaction_without_terminal_is_not_in_progress()
retry_notice_ends_with_its_compaction()
retry_notice_ends_with_its_turn()
double_ctrl_c_exits_consistently_across_chat_contexts()
help_lists_key_bindings_and_slash_commands()
