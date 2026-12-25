-- The whole chat, told what the bus would tell it. A test presses keys, says what
-- the lead does, and reads the transcript and the screen.
local CM = dofile(_repo_root .. "/tests/lua/conversation-manager/harness.lua")
local json = nefor.json
local T = { eq = CM.eq }

local clock = 0
nefor.engine.now = function()
  return os.date("!2026-01-01T%H:%M:%S", clock // 1000) .. (".%03dZ"):format(clock % 1000)
end

local function merged(base, fields)
  for key, value in pairs(fields or {}) do base[key] = value end
  return base
end

-- An entry of the transcript as one line of text.
local function line(entry)
  if entry.role == "user" then
    local where = entry.message_id and "" or entry.unrecorded == "queued" and "(queued) " or "(sent) "
    return "> " .. where .. entry.text
  elseif entry.role == "assistant" then
    local why = entry.reasoning and "[" .. entry.reasoning.text .. "] " or ""
    local model = entry.model and " -- " .. entry.model or ""
    return why .. entry.text .. (entry.streaming and "..." or "") .. model
  elseif entry.kind == "tool_call" then
    local output = type(entry.output) == "table" and json.encode(entry.output) or entry.output
    return entry.name .. (entry.error and " failed" or "") .. (output and ": " .. output or "...")
  elseif entry.kind == "graph_result" then return "workflow " .. entry.run_id
  elseif entry.kind == "compaction" then return "compaction " .. entry.status
  elseif entry.kind == "error" then return "error: " .. entry.title .. ": " .. entry.message
  elseif entry.kind == "agents_md" then return "read " .. entry.path .. ": " .. entry.text end
  return entry.text
end

local function texts(widget, out)
  out[#out + 1] = widget.content or widget.source
  if widget.spans then
    local spans = {}
    for _, span in ipairs(widget.spans) do spans[#spans + 1] = span.text or span.content end
    out[#out + 1] = table.concat(spans)
  end
  if widget.child then texts(widget.child, out) end
  for _, child in ipairs(widget.children or {}) do texts(child, out) end
  return out
end

-- All that is written in a widget, one after the other.
function T.texts(widget) return texts(widget, {}) end

local function find(widget, key)
  if widget.key == key then return widget end
  if widget.child then return find(widget.child, key) end
  for _, child in ipairs(widget.children or {}) do
    local found = find(child, key)
    if found then return found end
  end
end

-- A chat with its session open, or one that is about to open the session that
-- `opening` names. `given` is what chat/init.lua takes besides the settings,
-- and `settings` to change.
function T.open(opening, given)
  local limits = { mentioned_file_bytes = 16 * 1024, remembered_prompts = 50 }
  local settings = { provider = "p", model = "m", limits = limits, pasted_images_folder = "/pictures" }
  for name, value in pairs(given and given.settings or {}) do settings[name] = value end
  local spec = require("frontend.terminal_chat").new(settings, opening, given)
  local chat = { rows = {}, state = spec.initial_state }
  local timers = {}

  -- What the chat did: the kinds of what it published, and other effects. What
  -- it tells the terminal is in `commands`.
  local function did(effects)
    local kinds = {}
    chat.published, chat.commands = {}, {}
    for _, effect in ipairs(effects) do
      if effect.kind == "publish" then
        kinds[#kinds + 1] = effect.body.kind
        chat.published[#chat.published + 1] = effect.body
      elseif effect.kind == "dispatch_after" then
        timers[#timers + 1] = { at = clock + effect.delay_ms, body = effect.body }
      elseif effect.kind == "display" then
        chat.commands[#chat.commands + 1] = effect.command
      else
        kinds[#kinds + 1] = effect.kind
        chat.effect = effect
      end
    end
    return kinds
  end

  local function update(message, is_input)
    local effects
    chat.state, effects = spec.update(chat.state, message, is_input)
    return did(effects)
  end

  -- A message from the bus.
  function chat.hears(body)
    return update(merged(body), false)
  end

  -- Presses these keys one after the other, and says what the last one did.
  function chat.press(...)
    local kinds
    for _, key in ipairs { ... } do kinds = update({ kind = "key." .. key }, true) end
    return kinds
  end

  function chat.types(text)
    return update({ kind = "input.change", value = text }, true)
  end

  -- The person sends a line.
  function chat.sends(text)
    return update({ kind = "input.submit", value = text }, true)
  end

  -- Time passes, the timers that the chat set go off, and the clock on screen moves.
  function chat.wait(ms)
    clock = clock + ms
    local due, later, kinds = {}, {}, {}
    for _, timer in ipairs(timers) do table.insert(timer.at <= clock and due or later, timer) end
    timers = later
    for _, timer in ipairs(due) do
      for _, kind in ipairs(chat.hears(timer.body)) do kinds[#kinds + 1] = kind end
    end
    if chat.ticks() then chat.hears { kind = "frontend.tick" } end
    return kinds
  end

  -- A conversation whose facts reach the chat as conversation-manager sends them,
  -- and the session file as it is written.
  function chat.conversation(id)
    return CM.chat(id, nil, function(event)
      local recorded = { kind = "conversation.fact.recorded", session_id = "s",
        event = require("libs.conversation-manager.images").described(event) }
      chat.saves(recorded, "conversation-manager")
      chat.hears(json.decode(json.encode(recorded)))
    end)
  end

  -- The lead's conversation, on screen from the start.
  function chat.lead()
    local lead = chat.conversation("lead")
    lead.add("active_selected")
    return lead
  end

  function chat.saves(body, from, target)
    chat.rows[#chat.rows + 1] = { origin = "step", target = target,
      payload = json.encode { type = "event", from = from, ts = "at", body = body } }
  end

  -- A workflow ends, and the lead is told.
  function chat.workflow_ends(run_id)
    local body = { kind = "chat.graph_result.append", run_id = run_id, status = "success", duration_ms = 25,
      invocation_label = "Label", nodes = { { id = "node", role = "llm" } } }
    chat.saves(body, "lead-workflow", "nefor-tui")
    return chat.hears(body)
  end

  -- What MAG says of a workflow.
  function chat.mag(kind, body)
    return chat.hears(merged({ kind = "mag." .. kind }, body))
  end

  -- The part of the screen with this name.
  function chat.widget(key)
    return find(spec.view(chat.state, error), key)
  end

  -- Whether something on screen changes with the time alone.
  function chat.ticks()
    return spec.needs_tick(chat.state)
  end

  -- The rows of the sidebar, under its title.
  function chat.sidebar()
    local rows = {}
    for i, row in ipairs(chat.widget("sidebar").child.child.children) do
      if i > 2 then rows[i - 2] = table.concat(texts(row, {})) end
    end
    return rows
  end

  function chat.lines()
    local out = {}
    for _, entry in chat.state.entries:each() do out[#out + 1] = line(entry) end
    return out
  end

  function chat.busy()
    local state = chat.state
    return state.awaiting_answer or state.entries:find("streaming") ~= nil or state.active_turn_id ~= nil
  end

  function chat.entry(id)
    for _, entry in chat.state.entries:each() do
      if entry.id == id or entry.message_id == id or entry.run_id == id then return entry end
    end
  end

  -- Everything that is written on the screen.
  function chat.screen()
    return table.concat(texts(spec.view(chat.state, error), {}), "\n")
  end

  function chat.shows(text)
    local screen = chat.screen()
    if not screen:find(text, 1, true) then error("not on the screen: " .. text .. "\n" .. screen, 2) end
  end

  if not opening then
    chat.hears { kind = "sessions.session_start", session_id = "s", producer_id = "p" }
  end
  return chat
end

-- The chat of a nefor that opens a session with these rows.
function T.reopen(rows)
  local chat = T.open { operation = "resume", session_id = "s", request_id = "r" }
  chat.hears(require("frontend.saved_session").prepare(rows, "s"))
  return chat
end

return T
