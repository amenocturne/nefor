-- The mock host has a fixed wire prefix. Give the second process its own.
local host = nefor
nefor = setmetatable({ name = 'effortless', emit = function(kind, body)
  return host.emit_raw('effortless.' .. kind, body)
end }, { __index = host })
dofile(assert(os.getenv('NEFOR_FLOW_PROVIDER')))
