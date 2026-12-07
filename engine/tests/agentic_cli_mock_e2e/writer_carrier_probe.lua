-- Observe the stock writer-evidence carrier on MAG's native wire. With
-- NEFOR_TEST_INTERLEAVE_WRITER_READ=1 an unrelated near-limit context read
-- is interleaved; NEFOR_TEST_REFUSE_WRITER_HINT=1 refuses the hint frame.
return function(phase, value)
  if phase ~= "actor-start" then return value end
  local mag
  for _, step in ipairs(value) do
    for _, spec in ipairs(step.actors or {}) do
      if spec.name == "mag" then mag = spec end
    end
  end
local original_mag_wire = nefor.engine.deliver
local original_frame_check = nefor.engine.check_frame
local unrelated, causal = "fixture-unrelated-writer-context", nil
local frame_limit = 16 * 1024 * 1024
if os.getenv("NEFOR_TEST_INTERLEAVE_WRITER_READ") == "1" then
  local original_ingress, original_egress = mag.from_plugin, mag.to_plugin
  mag.from_plugin = function(envs)
    for _, env in ipairs(envs) do
      local b = env.body
      if not causal and b.kind == "conversation.context.request" and b.writer_event_ids then
        causal = b.request_id
        local request, injected = {}, {}
        for k, v in pairs(env) do injected[k] = v end
        for k, v in pairs(b) do if k ~= "writer_event_ids" then request[k] = v end end
        request.request_id = unrelated
        injected.body = request
        original_ingress({ injected })
      end
      original_ingress({ env })
    end
  end
  mag.to_plugin = function(envs)
    for i, env in ipairs(envs) do
      local b = env.body
      if b.kind == "conversation.context.snapshot" and b.request_id == unrelated then
        assert(env.from == "conversation-manager" and b.found == true)
        local copy, nested = {}, {}
        for k, v in pairs(env) do copy[k] = v end
        for k, v in pairs(b) do nested[k] = v end
        copy.body = nested
        local function encode()
          return nefor.json.encode({ type = copy.type, from = copy.from, ts = copy.ts, body = nested })
        end
        -- Pad only the private native test frame, not the manager or saved log.
        nested.fixture_padding = ""
        nested.fixture_padding = string.rep("p", frame_limit - 1 - #encode())
        local baseline = encode()
        assert(#baseline + 1 == frame_limit and original_frame_check(baseline))
        envs[i] = copy
      end
    end
    return original_egress(envs)
  end
end
nefor.engine.check_frame = function(wire)
  local decoded = nefor.json.decode(wire)
  if decoded.body and decoded.body.writer_flush_receipts then
    local f = assert(io.open("writer-carrier.preflight", "ab")); f:write(decoded.body.request_id or "other", "\n"); assert(f:close())
    if os.getenv("NEFOR_TEST_REFUSE_WRITER_HINT") == "1" then return nil, { code = "frame_too_large" } end
  end
  return original_frame_check(wire)
end
nefor.engine.deliver = function(peer, wire)
  if peer == "mag" then
    local body = nefor.json.decode(wire).body
    local f = assert(io.open("writer-carrier.egress", "ab"))
    f:write(nefor.json.encode({ kind = body.kind, evidence = body.writer_flush_receipts and #body.writer_flush_receipts or 0,
      request_id = body.request_id, matched = causal ~= nil and body.request_id == causal,
      bytes = #wire + 1, conversation_id = body.conversation_id }), "\n")
    assert(f:close())
  end
  return original_mag_wire(peer, wire)
end
  return value
end
