-- examples/nefor-agent/ncp.lua — NCP v0.1 protocol implementation (Lua).
--
-- ## Public API
--
--   ncp.invoke_from_plugin(source, payload)  -- broker hook for inbound lines
--   ncp.dispatch(current_log)                -- broker hook after each emission
--   ncp.spawn(cfg)                           -- register a wrapper (transforms)
--
-- ## Architecture (post wrapper-callback refactor)
--
-- Wrappers' `from_plugin` and `to_plugin` are **batched side-effecting
-- callbacks**, not transforms. The framework hands a LIST of parsed
-- envelopes (`envs`) to the wrapper per dispatch tick; the wrapper iterates
-- the list and decides what (if anything) flows onto the bus or down to a
-- peer's stdin. The framework never inspects the return value.
--
-- Single-envelope is just a one-element list — wrappers that don't care
-- about batching write `for _, env in ipairs(envs) do ... end` and the
-- semantics match the per-envelope contract that came before. Wrappers
-- that benefit from batching (TUI re-rendering on resume, provider
-- history rebuild) read across the batch and amortise work.
--
-- Two outbound paths into the broker, deliberately distinct:
--
-- * `nefor.engine.send(payload, target?)` — **emission**. Appends a Step
--   entry to the bus log; the broker's drain fires `dispatch` for the new
--   tail, which iterates wrappers and calls each `to_plugin(env)`.
--   `target` is informational on the log entry (the default `to_plugin`
--   uses it to deliver only to that peer).
-- * `nefor.engine.deliver(peer, payload)` — **delivery**. Writes one line
--   to one peer's stdin without logging. Used inside `to_plugin` to push
--   the event to the wrapped Rust binary (or by any callback that needs a
--   targeted side-effect that should NOT show up on the bus).
--
-- The bus log holds **only what was explicitly published via `send`** —
-- symmetric for plugin emissions and Lua emissions. Plugin-emitted lines
-- the wrapper doesn't republish never appear on the bus.
--
-- ## Plugin-line flow (inbound)
--
-- Broker receives `payload` from plugin P:
--   1. Broker calls `M.invoke_from_plugin(P, payload)`.
--   2. We decode payload as JSON. Bad JSON → `error` reply via deliver
--      (targeted at P; doesn't pollute bus log).
--   3. `type:"system"` envelopes (ready handshake) are handled
--      framework-level here: they synthesize ready_ok / replay etc. and
--      do NOT reach the wrapper's `from_plugin`. NCP framework owns the
--      handshake.
--   4. `type:"event"` envelopes go to `plugin_transforms[P].from_plugin`,
--      called as a batched side-effecting callback with a one-element
--      `envs` list (the broker hands us one line per call). Default (no
--      `from_plugin` registered) publishes the envelope verbatim via
--      `engine.send` so the bus sees the plugin's emission.
--
-- ## Bus-event flow (outbound, every wrapper)
--
-- Broker drains new tail entries through `M.dispatch(current_log)`:
--   1. Skip Plugin entries — those are engine-injected synthetics
--      (typed process lifecycle facts); they go through their own translation
--      below.
--   2. Step entries are bus emissions. We decode the payload and
--      accumulate per-peer batches; once the entire new-tail slice has
--      been walked, each registered wrapper's `to_plugin(envs)` fires
--      ONCE per dispatch tick with all envelopes destined for that peer
--      this tick. Default callback iterates `envs` and delivers each
--      envelope verbatim to the wrapper's peer (skipping self-emissions
--      and respecting log-entry `target` if set).
--   3. Engine entries (synthetic `engine.*`) go through the engine
--      translator (`handle_engine_envelope`) which decides whether to
--      publish chat-popup events.
--
-- Wrappers that want bespoke routing override `to_plugin`. Wrappers that
-- speak the canonical bus shape can omit it entirely and let the default
-- pass through.
--
-- ## Replay window
--
-- Wrapper envelopes carry positional session history for that delivery.
--
-- ## Why `from_plugin` is not a transform
--
-- The wrapper owns *publishing* (call send or don't); the framework
-- owns nothing more than the system handshake. Keeping translation and
-- publishing in one callback would conflate "translate the shape" with
-- "decide whether to publish" and obscure the replay/persistence path.

local engine_protocol = require("nefor.engine_protocol")
local ncp_protocol = require("nefor.ncp_protocol")
local chat_protocol = require("nefor.chat_protocol")
local json = nefor.json
local json_data = require("nefor.json_copy")
local utf8_prefix = require("nefor.utf8_prefix")
local replay = require("libs.sessions.replay")
local private_action_marker = require("nefor.action_protocol").pending_result_kind
local private_tool_marker = require("nefor.tool_protocol").pending_result_kind
local instruction_memory = require("nefor.tool_protocol").instruction_memory_recorded.kind

local M = {}

-- Common eligibility before application routing in either scan. The live
-- private-tool reply exception is applied separately, only for MAG.
function M.step_event(env)
  return type(env) == "table" and env.type == "event" and type(env.body) == "table"
    and env.body.kind ~= private_action_marker
end

-- Protocol constants.
local NCP_VERSION    = "0.1"
local ENGINE_VERSION = "0.1.0"

-- Each ready peer retains its own reader across attachment and live delivery.
local ready_plugins = {}

-- Per-plugin envelope callbacks, keyed by plugin name.
--   { from_plugin = function|nil, to_plugin = function|nil,
--     to_plugin_readonly = boolean }
-- `to_plugin_readonly` promises that the callback only inspects envelopes. The
-- conservative default is false so custom wrappers retain mutation isolation.
local plugin_transforms = {}

-- Lightweight counters expose representation work to focused tests and
-- synthetic benchmarks without changing delivery behavior.
local work_stats = {
  decodes = 0,
  encodes = 0,
  deep_copy_roots = 0,
  deep_copy_tables = 0,
  encode_cache_hits = 0,
}

-- FIFO queue of `chat.popup` envelope tables awaiting nefor-tui's ready.
local pending_chat_popups = {}

-- High-water mark for `M.dispatch`: the highest index of `current_log`
-- already processed. The broker grows the same persistent log table on
-- each invocation; without this, `dispatch` would re-fire to_plugin for
-- entries it already handled when called multiple times in a single
-- session (e.g. once per inbound line, repeatedly cascading through
-- `drain_pending_dispatch`).
local dispatch_hwm = 0
local dispatch_route
local dispatch_route_with_index

local function call_route(route, with_index, env, peer, origin, index)
  if with_index == true then return route(env, peer, origin, index) end
  return route(env, peer, origin)
end

-- ------------------------------------------------------------------
-- helpers
-- ------------------------------------------------------------------

local function try_decode(s)
  work_stats.decodes = work_stats.decodes + 1
  local ok, v = pcall(json.decode, s)
  if not ok then return nil, tostring(v) end
  return v, nil
end

local function encode(v)
  work_stats.encodes = work_stats.encodes + 1
  return json.encode(v)
end

-- Recursive deep-copy for envelopes shared across multiple wrappers'
-- to_plugin callbacks. Without this a wrapper that mutates `env.body`
-- in place leaks the mutation into every subsequent wrapper's view —
-- the dispatch loop calls each wrapper with the same envelope table.
-- JSON-shaped values are safe to deep-copy with this naive walk (no
-- metatables, no cycles).
local function deep_copy(v, is_root)
  if type(v) ~= "table" then return v end
  if is_root then work_stats.deep_copy_roots = work_stats.deep_copy_roots + 1 end
  return json_data.copy(v, function()
    work_stats.deep_copy_tables = work_stats.deep_copy_tables + 1
  end)
end

local function engine_envelope(body_tbl, kind)
  return {
    type = kind,
    from = "engine",
    ts   = nefor.engine.now(),
    body = body_tbl,
  }
end

-- Targeted error reply via `deliver` — no log entry, no bus traffic for
-- a peer's protocol fault. The peer sees the error on its stdin; the
-- rest of the bus is unaffected.
local function deliver_error(target, code, message)
  local payload = encode(engine_envelope({
    kind    = "error",
    code    = code,
    message = message,
  }, "system"))
  pcall(nefor.engine.deliver, target, payload)
end

local function deliver_ready_ok(target)
  local payload = encode(engine_envelope({
    kind           = "ready_ok",
    engine_version = ENGINE_VERSION,
  }, "system"))
  pcall(nefor.engine.deliver, target, payload)
end

-- ------------------------------------------------------------------
-- system message handling (NCP handshake — framework-level)
-- ------------------------------------------------------------------

local replay_prior_events  -- forward decl

local function handle_ready(origin, body, current_log)
  if type(body.protocol_version) ~= "string" then
    deliver_error(origin, "invalid_ready",
      "ready body missing required string field 'protocol_version'")
    return
  end
  if body.protocol_version ~= NCP_VERSION then
    deliver_error(origin, "protocol_version_mismatch",
      "engine speaks NCP " .. NCP_VERSION ..
      "; plugin declared '" .. body.protocol_version .. "'")
    return
  end
  if ready_plugins[origin] then
    deliver_error(origin, "invalid_ready",
      "plugin already ready; 'ready' is only valid as the first message")
    return
  end

  ready_plugins[origin] = replay.reader()
  deliver_ready_ok(origin)
  replay_prior_events(origin, current_log)

  -- Flush any popups buffered while nefor-tui was still booting.
  if origin == "nefor-tui" and #pending_chat_popups > 0 then
    for _, popup in ipairs(pending_chat_popups) do
      pcall(nefor.engine.deliver, "nefor-tui", encode(popup))
    end
    pending_chat_popups = {}
  end
end

local function handle_system(origin, body, current_log)
  if type(body) ~= "table" or type(body.kind) ~= "string" then
    deliver_error(origin, "malformed_envelope", "system body missing 'kind'")
    return
  end
  if body.kind == "ready" then
    handle_ready(origin, body, current_log)
    return
  end
  deliver_error(origin, "unknown_kind",
    "plugins may only send 'ready' as a system kind; got '" .. body.kind .. "'")
end

-- ------------------------------------------------------------------
-- replay-on-attach
-- ------------------------------------------------------------------
--
-- When a plugin readies after others have already been emitting, it
-- needs to see the bus events it missed. We re-deliver the prior bus
-- log to the new attacher by walking it and accumulating a single envs
-- list, then calling its wrapper's to_plugin (if any) ONCE with the
-- whole list, exactly as if the entries were dispatched together in a
-- single tick.
--
-- We DON'T republish via `send` (that would re-fire every wrapper's
-- to_plugin again, doubling traffic). We invoke the new attacher's
-- to_plugin directly with the parsed envelopes.

-- Default to_plugin path for a single envelope. Used both as the
-- per-envelope inner step of the framework default (when a wrapper has
-- no `to_plugin` override) and by no-override peers iterating their own
-- batches via the framework default.
-- Diagnostics are bus-local and bounded: never send them through the egress
-- path which failed, or replay a callback whose partial effects are unknown.
local function bounded_diagnostic(value)
  return (utf8_prefix.take(tostring(value), 512))
end

local function delivery_failed(target, phase, extent, err, envs, error_kind, positioned_callback)
  local correlations = {}
  for i, env in ipairs(envs) do
    if i > 16 then break end
    local item = {}
    for _, key in ipairs({ "kind", "id", "in_reply_to", "run_id", "chat_id", "request_id", "model", "conversation_id", "provider" }) do
      local value = env.body and env.body[key]
      -- Correlation identity must never be shortened into another identity.
      if type(value) == "string" and #value <= 512 then item[key] = value end
    end
    correlations[#correlations + 1] = item
  end
  local ok, failure = pcall(function()
    nefor.engine.send(encode({ type = "event", from = "engine", ts = nefor.engine.now(),
      body = ncp_protocol.delivery_failed { peer = target, phase = phase,
        extent = extent, error_kind = error_kind, message = bounded_diagnostic(err), correlations = correlations,
        count = #envs, positioned_callback = positioned_callback } }))
  end)
  if not ok then
    nefor.log.error("ncp: delivery failure observation could not be published", {
      peer = target, error = bounded_diagnostic(failure),
    })
  end
  return ok
end

-- A local producer that cannot enqueue a terminal retires authority through
-- the same ordered consumer as NCP egress failures, including detached runs.
-- Keep diagnostic content fixed and put only correlation metadata in the log.
function M.report_private_tool_terminal_failure(peer, id)
  local correlation = type(id) == "string" and #id > 0 and #id <= 512 and id or nil
  return delivery_failed(peer, "publication", "none", "Private tool terminal could not be published",
    { { body = { kind = "tool.result", id = correlation } } })
end

local function delivery_phase(kind)
  if kind == "frame_too_large" or kind == "invalid_framing" then return "admission" end
  if kind == "writer_closed" or kind == "unavailable" then return "enqueue" end
end

local function default_deliver_for(target, env, entry_target, encoded_cache)
  -- Default to_plugin: deliver the envelope verbatim to `target`,
  -- subject to:
  --   * skip if env.from == target (don't echo a peer's emission back
  --     to itself)
  --   * skip if entry_target is set and != target (a `send(payload, X)`
  --     was addressed at X; other peers shouldn't see it)
  --   * skip if kind starts with "<peer>." and <peer> != target —
  --     legacy peer-prefixed routing convention
  if env.from == target then return end
  if entry_target ~= nil and entry_target ~= target then return end

  -- Legacy peer-prefix routing: kinds shaped "<peer>.<rest>" addressed
  -- at one specific peer (other than the sender) deliver only to that
  -- peer. We only apply this when the prefix actually matches a ready
  -- peer (avoids false positives on generic kinds like "test.ping" or
  -- "chat.stream.delta" whose first component is not a peer name).
  local k = env.body and env.body.kind
  if type(k) == "string" then
    local prefix = k:match("^([^.]+)%.")
    if prefix and prefix ~= env.from and ready_plugins[prefix] then
      if prefix ~= target then return end
    end
  end

  -- Strip framework-only fields (`replay`, …) when encoding for the
  -- wire; the protocol parser rejects unknown envelope fields.
  local payload = encoded_cache and encoded_cache[env]
  if payload then
    work_stats.encode_cache_hits = work_stats.encode_cache_hits + 1
  else
    local ok, result = pcall(encode, {
      type = env.type,
      from = env.from,
      ts   = env.ts,
      body = env.body,
    })
    if not ok then
      delivery_failed(target, "admission", "none", result, { env })
      return
    end
    payload = result
    if encoded_cache then encoded_cache[env] = payload end
  end
  local ok, err = pcall(nefor.engine.deliver, target, payload)
  if not ok then
    local error_kind = nefor.engine.error_kind(err)
    delivery_failed(target, delivery_phase(error_kind) or "enqueue", "none", err, { env }, error_kind)
  end
end

-- Fan a per-peer batch of envelopes (already deep-copied for this
-- peer's view) into the wrapper's `to_plugin(envs)` callback, or
-- default-deliver each envelope when no override is registered.
--
-- `entry_targets` is a parallel list of the source log entry's `target`
-- field (nil for broadcast, plugin name for targeted) — the default
-- delivery path consults it to filter peers other than the addressee.
-- Overrides still own ordinary routing. `session_control` is Lua-only
-- metadata classified from the original row, not the delivered envelope.
-- The broadcast-step bit is independent of cursor eligibility.
local function call_to_plugin_for_batch(target, envs, entry_targets, encoded_cache, current_log, entry_positions)
  local routed, targets, positions = {}, {}, {}
  for i, env in ipairs(envs) do
    if not (env.body and (env.body.kind == ncp_protocol.delivery_failed.kind or env.body.kind == instruction_memory)) then
      routed[#routed + 1] = env
      targets[#routed] = entry_targets[i]
      positions[#routed] = entry_positions[i]
    end
  end
  envs, entry_targets = routed, targets
  if #envs == 0 then return end
  local t = plugin_transforms[target]
  local cb = t and t.to_plugin
  if cb then
    local ok, err = pcall(function()
      if not t.fold_before_egress then return cb(envs) end
      -- An opted-in wrapper owns its ordered view at the original position
      -- of each routed envelope, not at the end of the broker's batch.
      -- Read prior/seeded broadcast facts as state, never as peer egress.
      for i, env in ipairs(envs) do
        local through = assert(positions[i], "missing egress source position")
        for index = t.fold_hwm + 1, through do
          local entry = current_log[index]
          if replay.broadcast_step(entry) then
            t.fold_before_egress({ origin = entry.origin, payload = entry.payload,
              historical = entry.historical, ts = entry.ts })
          end
          t.fold_hwm = index
        end
        local sent, failure = pcall(cb, { env })
        if not sent then
          -- A callback may already have sent this envelope. Do not retry it,
          -- but do not conflate it with other independently positioned calls.
          local kind = nefor.engine.error_kind(failure)
          delivery_failed(target, delivery_phase(kind) or "egress", "unknown", failure, { env }, kind, true)
        end
      end
    end)
    if not ok then
      -- Classify the failing operation, not the effects of earlier callback work.
      local error_kind = nefor.engine.error_kind(err)
      delivery_failed(target, delivery_phase(error_kind) or "egress", "unknown", err, envs, error_kind)
    end
    return
  end

  for i, env in ipairs(envs) do
    default_deliver_for(target, env, entry_targets[i], encoded_cache)
  end
end

-- Replay prior bus events to a freshly-readied peer. Walks the current
-- log up to the entry that triggered this ready (exclusive), filters to
-- bus emissions (Step entries), decodes each, accumulates a single envs
-- list (one entry per replayed envelope), and fires the new attacher's
-- to_plugin once with the whole batch.
--
-- Replay-on-attach replays "what's already on the bus" to one late
-- attacher. Recompute the replay cursor from the framing markers while
-- walking the prior log, mirroring `dispatch` without mutating the
-- global replay flag. A peer that readies after `sessions.replay.end`
-- must still treat recorded provider/tool commands as replay, not as
-- fresh live work.
replay_prior_events = function(target, current_log)
  local history = ready_plugins[target]
  local envs = {}
  local entry_targets, entry_positions = {}, {}
  for index, entry in ipairs(current_log) do
    if not entry.historical and entry.origin == "step" then
      -- Only re-deliver to this peer if the original emission was a
      -- broadcast (target nil) or addressed at this peer. Targeted
      -- emissions for other peers are not for this attacher.
      if entry.target == nil or entry.target == target then
        local decoded = select(1, try_decode(entry.payload))
        if M.step_event(decoded) and decoded.body.kind ~= private_tool_marker then
          local current_replay, frame = history(entry, decoded)
          local session_control = replay.bus_control(entry, decoded)
          if dispatch_route and not call_route(dispatch_route, dispatch_route_with_index, decoded, target, "attach", index) then goto next_entry end
          local from = (type(decoded.from) == "string") and decoded.from or "engine"
          local transform = plugin_transforms[target]
          local pure = transform == nil or transform.to_plugin == nil
              or transform.to_plugin_readonly == true
          envs[#envs + 1] = {
            type   = decoded.type,
            from   = from,
            ts     = decoded.ts,
            body   = pure and decoded.body or deep_copy(decoded.body, true),
            replay = current_replay,
            replay_frame = frame,
            session_control = session_control,
            original_broadcast_step = replay.original_broadcast_step(entry),
          }
          entry_targets[#entry_targets + 1] = entry.target
          entry_positions[#envs] = index
        end
      end
    end
    ::next_entry::
  end
  call_to_plugin_for_batch(target, envs, entry_targets, nil, current_log, entry_positions)
end

-- ------------------------------------------------------------------
-- engine envelopes (synthetic engine.*)
-- ------------------------------------------------------------------

local function handle_engine_envelope(decoded)
  local body = decoded.body
  if type(body) ~= "table" or type(body.kind) ~= "string" then return end

  if body.kind == engine_protocol.plugin_process_terminated.kind then
    local outcome = body.outcome or {}
    if outcome.kind ~= "clean_exit" then
      local chat_present = false
      for _, name in ipairs(nefor.engine.plugins()) do
        if name == "nefor-tui" then chat_present = true; break end
      end
      if chat_present then
        local detail = outcome.reason or outcome.code or outcome.signal or outcome.kind or "unknown"
        local popup = engine_envelope(chat_protocol.popup {
          level   = "error",
          title   = "plugin stopped",
          message = string.format("%s stopped (%s)", tostring(body.plugin or "<unknown>"), tostring(detail)),
          source  = "engine",
        }, "event")
        if not ready_plugins["nefor-tui"] then
          pending_chat_popups[#pending_chat_popups + 1] = popup
        else
          pcall(nefor.engine.deliver, "nefor-tui", encode(popup))
        end
      end
    end

    return
  end

end

-- ------------------------------------------------------------------
-- public entry points: invoke_from_plugin / invoke_from_plugin_batch
-- (broker → Lua, inbound lines)
-- ------------------------------------------------------------------
--
-- The broker's stdin reader hands inbound lines to Lua either one at a
-- time (`invoke_from_plugin`) or as a per-peer per-tick batch
-- (`invoke_from_plugin_batch`). The single-payload form is preserved for
-- test harnesses that drive synthetic inbound traffic; the batched form
-- is what production calls.
--
-- Batching matters when a peer bursts multiple lines into stdin between
-- broker dispatch ticks (replay flush, streaming-delta storms, rapid
-- tool-result fan-in). All event envelopes from the same peer in the
-- same tick coalesce into a single `from_plugin(envs)` invocation,
-- mirroring the outbound-side `to_plugin(envs)` shape from Phase A. The
-- wrapper amortises translation work across the batch.
--
-- System messages still fire individually (they have framework
-- semantics — handshake, replay-on-attach — that don't compose into a
-- batch).

-- Decode + classify a single payload. Returns one of:
--   { kind = "drop" }                 -- malformed, error already delivered
--   { kind = "system", body = ... }   -- caller forwards to handle_system
--   { kind = "event",  env  = ... }   -- caller batches into envs
local function classify_inbound_payload(source, raw_payload)
  if type(raw_payload) ~= "string" then
    return { kind = "drop" }
  end

  local decoded, decode_err = try_decode(raw_payload)
  if decode_err ~= nil then
    deliver_error(source, "malformed_envelope",
      "payload is not valid JSON: " .. decode_err)
    return { kind = "drop" }
  end
  if type(decoded) ~= "table" then
    deliver_error(source, "malformed_envelope",
      "payload is not a JSON object")
    return { kind = "drop" }
  end

  local t = decoded.type
  if t == "system" then
    return { kind = "system", body = decoded.body }
  end

  if t == "event" then
    if type(decoded.body) ~= "table" then
      deliver_error(source, "body_not_object",
        "event body must be a JSON object")
      return { kind = "drop" }
    end
    -- Drop events from non-ready plugins.
    if not ready_plugins[source] then
      deliver_error(source, "malformed_envelope",
        "received event before 'ready' handshake completed")
      return { kind = "drop" }
    end

    local from = (type(decoded.from) == "string") and decoded.from or source
    -- Run creation and mutation in the shipped workflow are published by
    -- trusted Lua, not received on a plugin pipe. Match before a wrapper
    -- republishes anything: its virtual label is not transport provenance.
    local kind = decoded.body.kind
    if kind == private_action_marker or kind == private_tool_marker then
      deliver_error(source, "reserved_action_control", "private action markers belong to local composition")
      return { kind = "drop" }
    end
    if kind == instruction_memory then
      deliver_error(source, "reserved_instruction_memory", "instruction observation records belong to local composition")
      return { kind = "drop" }
    end
    if kind == "mag.execute" or kind == "mag.apply"
        or (from == "cli" and kind == "tool.permission_response")
        or (from == "lead-workflow" and (kind == "tool.prepared" or kind == "tool.result")) then
      deliver_error(source, "reserved_workflow_control", "workflow control belongs to local composition")
      return { kind = "drop" }
    end
    -- Virtual senders may label events, but a registered transport identity
    -- can only be used by the process connected under that identity.
    if from ~= source and (plugin_transforms[from] or ready_plugins[from] or from == "engine" or from == "nefor-tui") then
      deliver_error(source, "invalid_sender", "event claims another transport identity")
      return { kind = "drop" }
    end
    if kind == "conversation.tool_settlement.pending"
        or kind == "conversation.inspection.request_pending" or kind == "conversation.inspection.reply_pending"
        or kind == "conversation.tool_result.reply"
        or (kind == "conversation.tool_result.request" and (source ~= "nefor-tui" or from ~= source))
        or (from == "conversation-manager" and (kind == "conversation.fact.recorded" or kind == "conversation.fact.rejected")) then
      deliver_error(source, "reserved_conversation_control", "settlement control belongs to local composition")
      return { kind = "drop" }
    end
    if replay.frame_control(from, decoded.body) or replay.supplementary_control(from, decoded.body) then
      deliver_error(source, "reserved_session_control", "session lifecycle controls are published by the Lua session actor")
      return { kind = "drop" }
    end
    return {
      kind = "event",
      env = {
        type = decoded.type,
        from = from,
        body = decoded.body,
      },
    }
  end

  deliver_error(source, "malformed_envelope",
    "envelope 'type' must be 'system' or 'event'")
  return { kind = "drop" }
end

-- Hand a per-peer batch of decoded event envelopes to the wrapper's
-- `from_plugin(envs)` callback (single invocation), or the framework
-- default (per-envelope `send`). Matches the outbound `to_plugin(envs)`
-- shape from Phase A.
local function deliver_event_batch_from(source, envs)
  if #envs == 0 then return end

  local hook = plugin_transforms[source] and plugin_transforms[source].from_plugin
  if hook then
    local ok, err = pcall(hook, envs)
    if not ok then
      -- The plugin's output was not published. Report it loudly here and
      -- with a code the plugin can parse.
      local message = "transform_error: from_plugin callback raised: " .. tostring(err)
      if nefor.log then nefor.log.error("ncp: plugin output dropped", { plugin = source, error = message }) end
      deliver_error(source, "host_error", message)
    end
    return
  end

  -- Default callback: publish each envelope verbatim onto the bus via
  -- `send` (broadcast). Wrappers without an explicit `from_plugin`
  -- behave as identity passthrough.
  for _, env in ipairs(envs) do
    nefor.engine.send(encode({
      type = "event",
      from = env.from,
      ts   = nefor.engine.now(),
      body = env.body,
    }))
  end
end

function M.invoke_from_plugin(source, raw_payload)
  if type(source) ~= "string" or source == "" then return end
  M.invoke_from_plugin_batch(source, { raw_payload })
end

function M.invoke_from_plugin_batch(source, raw_payloads)
  if type(source) ~= "string" or source == "" then return end
  if type(raw_payloads) ~= "table" then return end
  if #raw_payloads == 0 then return end

  local cl = M._current_log_ref or {}
  local envs = {}

  for _, raw in ipairs(raw_payloads) do
    local c = classify_inbound_payload(source, raw)
    if c.kind == "system" then
      -- System messages keep their per-envelope framework semantics
      -- (handshake, replay-on-attach). Flush any accumulated events
      -- before handling so cross-message ordering is preserved within
      -- a single peer's batch.
      if #envs > 0 then
        deliver_event_batch_from(source, envs)
        envs = {}
      end
      handle_system(source, c.body, cl)
    elseif c.kind == "event" then
      envs[#envs + 1] = c.env
    end
    -- "drop" classifications already emitted their error reply.
  end

  deliver_event_batch_from(source, envs)
end

-- ------------------------------------------------------------------
-- public entry point: dispatch (broker → Lua, every new bus entry)
-- ------------------------------------------------------------------

-- Dispatch processes new entries only. The broker passes the same
-- current_log table on every call (it grows in place); re-calls without
-- growth shouldn't re-fire to_plugin for entries already handled. We
-- track a high-water mark per-log via a hidden field.
--
-- Batched fan-out: the new tail can hold N step entries in one drain
-- tick (cascade from a wrapper's own `engine.send`, replay burst from
-- sessions, etc.). We accumulate per-peer envs lists across the whole
-- tail, then fire each ready wrapper's `to_plugin(envs)` ONCE with its
-- batch. Engine-origin entries (synthetic engine.*) interleave; they
-- run through `handle_engine_envelope` in their original position,
-- and the composition can select live engine facts for the same ordered
-- per-peer batch. Attachment catches up only the step events selected
-- by the same route with origin "attach" (never the live engine facts).
function M.dispatch(current_log, route, with_index)
  dispatch_route = route
  dispatch_route_with_index = with_index
  -- Stash the current_log ref so `invoke_from_plugin` (which the broker
  -- calls in a different code path) can use it for replay-on-attach.
  M._current_log_ref = current_log

  local tail_index = #current_log
  if tail_index == 0 then return end

  if tail_index <= dispatch_hwm then return end

  -- Snapshot the ready peer list once per dispatch tick. The result
  -- shape is:
  --   per_peer_envs[name]    = { env1, env2, ... }   (deep-copied bodies)
  --   per_peer_targets[name] = { entry.target1, ... }  (parallel array)
  local plugins_snapshot = nefor.engine.plugins()
  local per_peer_envs = {}
  local per_peer_targets, per_peer_positions = {}, {}
  for _, name in ipairs(plugins_snapshot) do
    if ready_plugins[name] then
      per_peer_envs[name] = {}
      per_peer_targets[name], per_peer_positions[name] = {}, {}
    end
  end

  -- Continue each ready peer’s reader from where its attachment scan ended.
  for i = dispatch_hwm + 1, tail_index do
    local entry = current_log[i]
    if entry.historical then
      -- Imported rows are inputs to config folds, not to legacy peers.
    elseif entry.origin == "engine" then
      local decoded, decode_err = try_decode(entry.payload)
      if decode_err == nil and type(decoded) == "table" then
        handle_engine_envelope(decoded)
        if route and decoded.type == "event" and type(decoded.body) == "table" then
          for _, name in ipairs(plugins_snapshot) do
            local envs = per_peer_envs[name]
            if envs and call_route(route, with_index, decoded, name, "engine", i) then
              local env = deep_copy(decoded, true)
              env.session_control = nil
              env.replay_frame = nil
              env.original_broadcast_step = nil
              envs[#envs + 1] = env
              per_peer_targets[name][#envs], per_peer_positions[name][#envs] = name, i
            end
          end
        end
      end
    elseif entry.origin == "step" then
      local decoded = select(1, try_decode(entry.payload))
      if M.step_event(decoded) then
        local from = (type(decoded.from) == "string") and decoded.from or "engine"
        local session_control = replay.bus_control(entry, decoded)
        local original_broadcast_step = replay.original_broadcast_step(entry)
        local shared = {}
        for _, name in ipairs(plugins_snapshot) do
          local history = ready_plugins[name]
          if history then
            local current_replay, frame = history(entry, decoded)
            local private_tool = decoded.body.kind == private_tool_marker
            if private_tool and (not route or name ~= "mag" or current_replay or not original_broadcast_step
                or not plugin_transforms[name] or not plugin_transforms[name].to_plugin) then goto next_peer end
            if route then
              local allowed, route_scope = call_route(route, with_index, decoded, name, "step", i)
              if not allowed or (private_tool and route_scope ~= "private_tool_reply") then goto next_peer end
            end
            local key = frame or current_replay
            local shared_env = shared[key]
            if not shared_env then
              shared_env = { type = decoded.type, from = from, ts = decoded.ts,
                body = decoded.body, replay = current_replay, replay_frame = frame,
                session_control = session_control, original_broadcast_step = original_broadcast_step,
                private_tool_marker_payload = private_tool and entry.payload or nil }
              shared[key] = shared_env
            end
            local transform = plugin_transforms[name]
            local pure = transform == nil or transform.to_plugin == nil
                or transform.to_plugin_readonly == true
            local envs = per_peer_envs[name]
            if pure then
              envs[#envs + 1] = shared_env
            else
              envs[#envs + 1] = {
                type   = decoded.type,
                from   = from,
                ts     = decoded.ts,
                body   = deep_copy(decoded.body, true),
                replay = current_replay,
                replay_frame = frame,
                session_control = session_control,
                original_broadcast_step = original_broadcast_step,
                private_tool_marker_payload = private_tool and entry.payload or nil,
              }
            end
            local tgts = per_peer_targets[name]
            tgts[#tgts + 1] = entry.target
            per_peer_positions[name][#envs] = i
          end
          ::next_peer::
        end
      end
    end
    -- Plugin-origin entries don't appear in the post-refactor flow
    -- (handle_line no longer auto-logs); ignore them defensively.
  end

  -- Fire each peer's batched to_plugin once. Order across peers
  -- mirrors `plugins_snapshot` (registration order), the same order
  -- the per-entry loop used pre-refactor.
  local encoded_cache = {}
  for _, name in ipairs(plugins_snapshot) do
    if ready_plugins[name] then
      call_to_plugin_for_batch(name, per_peer_envs[name], per_peer_targets[name], encoded_cache,
        current_log, per_peer_positions[name])
    end
  end

  dispatch_hwm = tail_index
end

-- ------------------------------------------------------------------
-- public spawn API
-- ------------------------------------------------------------------

local SPAWN_VALID_KEYS = {
  name        = true,
  command     = true,
  terminal    = true,
  from_plugin = true,
  to_plugin   = true,
  to_plugin_readonly = true,
  fold_before_egress = true,
}

function M.spawn(cfg)
  if type(cfg) ~= "table" then
    error("ncp.spawn: expected table config, got " .. type(cfg), 2)
  end
  if type(cfg.name) ~= "string" or cfg.name == "" then
    error("ncp.spawn: 'name' is required (non-empty string)", 2)
  end

  local from_plugin = cfg.from_plugin
  local to_plugin   = cfg.to_plugin
  local to_plugin_readonly = cfg.to_plugin_readonly
  local fold_before_egress = cfg.fold_before_egress
  if fold_before_egress ~= nil and (type(fold_before_egress) ~= "function" or type(to_plugin) ~= "function") then
    error("ncp.spawn: 'fold_before_egress' requires a function and a 'to_plugin' callback", 2)
  end
  if to_plugin_readonly ~= nil and type(to_plugin_readonly) ~= "boolean" then
    error("ncp.spawn: 'to_plugin_readonly' must be a boolean or nil", 2)
  end
  if from_plugin ~= nil and type(from_plugin) ~= "function" then
    error("ncp.spawn: 'from_plugin' must be a function or nil", 2)
  end
  if to_plugin ~= nil and type(to_plugin) ~= "function" then
    error("ncp.spawn: 'to_plugin' must be a function or nil", 2)
  end

  for k, _ in pairs(cfg) do
    if not SPAWN_VALID_KEYS[k] then
      local hint
      if k == "env" then
        hint = "ncp.spawn: unknown field 'env'; pass values via CLI args inside the command array, e.g. `command = { binary, \"--name\", \"ollama\" }`"
      elseif k == "args" then
        hint = "ncp.spawn: unknown field 'args'; put args inside the command array, e.g. `command = { binary, \"--flag\", \"value\" }`"
      elseif k == "cwd" then
        hint = "ncp.spawn: unknown field 'cwd'; plugin commands inherit the engine working directory"
      else
        hint = "ncp.spawn: unknown field '" .. tostring(k) .. "'"
      end
      error(hint, 2)
    end
  end

  nefor.plugins.spawn({
    name     = cfg.name,
    command  = cfg.command,
    terminal = cfg.terminal,
  })

  -- Native registration validates the name first. A rejected spawn must
  -- not replace a live peer's transforms or reset its ordered fold cursor.
  -- Always register the wrapper (even with nil callbacks) so dispatch
  -- knows the peer is "owned" by a wrapper. A nil callback = framework
  -- default applies.
  plugin_transforms[cfg.name] = {
    from_plugin    = from_plugin,
    to_plugin      = to_plugin,
    to_plugin_readonly = to_plugin_readonly == true,
    fold_before_egress = fold_before_egress, fold_hwm = 0,
  }
end

-- ------------------------------------------------------------------
-- test escape hatches
-- ------------------------------------------------------------------

function M._reset()
  ready_plugins      = {}
  plugin_transforms  = {}
  pending_chat_popups = {}
  dispatch_hwm       = 0
  work_stats = {
    decodes = 0,
    encodes = 0,
    deep_copy_roots = 0,
    deep_copy_tables = 0,
    encode_cache_hits = 0,
  }
  M._current_log_ref = nil
end

function M._test_stats()
  local out = {}
  for k, v in pairs(work_stats) do out[k] = v end
  return out
end

function M._test_set_transforms(name, transforms)
  plugin_transforms[name] = transforms
end

-- Tests sometimes need to mark a peer as ready without going through
-- the JSON handshake. Production code shouldn't need this.
function M._test_set_ready(name, flag)
  if flag then
    ready_plugins[name] = replay.reader()
  else
    ready_plugins[name] = nil
  end
end

return M
