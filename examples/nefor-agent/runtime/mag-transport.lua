-- How the MAG actor's traffic is shaped between the log and the `mag`
-- process. Three layers wrap its spec, innermost first:
--
--   process <-> writer evidence <-> settlement ingress / private replies <-> log
--
--   - writer evidence (runtime/mag-writer-evidence.lua) takes the row IDs off
--     MAG's context requests and adds receipts to what MAG receives;
--   - the tool results MAG records reach the conversation reader through its
--     settlement ingress, with only a small marker on the log; everything else
--     MAG says goes on the log;
--   - basic-tools' private replies reach MAG in order with the rest of its
--     input, and the parts of a provider call MAG does not read stay on the
--     log without being queued for it.
local private_tool_replies = require("libs.compositors.private-tool-replies")
local provider_protocol = require("nefor.provider_protocol")

-- MAG reads the conversation reader's events and the providers' context
-- reports, but none of the rest of a provider call.
local provider_messages_not_for_mag = {
  [provider_protocol.invoke_requested.kind] = true,
  [provider_protocol.cancel_requested.kind] = true,
  [provider_protocol.generate.kind] = true,
  [provider_protocol.cancel.kind] = true,
  [provider_protocol.event_reported.kind] = true,
  [provider_protocol.invoke_rejected.kind] = true,
  [provider_protocol.cancel_rejected.kind] = true,
  [provider_protocol.event_rejected.kind] = true,
  [provider_protocol.context_usage.kind] = true,
}

-- opts: { sessions, writer_evidence, settlement_ingress, private_tool_transport }.
return function(mag, opts)
  opts.writer_evidence.wrap(mag, opts.sessions)

  local publish_from_mag = mag.from_plugin
  mag.from_plugin = function(envs)
    for _, env in ipairs(envs) do
      if not opts.settlement_ingress.publish(env) then publish_from_mag({ env }) end
    end
  end

  mag.to_plugin = private_tool_replies.mag_egress {
    transport = opts.private_tool_transport, error_kind = nefor.engine.error_kind,
    ordinary = mag.to_plugin, deliver = function(...) return nefor.engine.deliver(...) end,
    not_for_mag = provider_messages_not_for_mag,
  }
  return mag
end
