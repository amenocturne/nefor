local mock = require("libs.mock-provider")
mock.serve { respond = function(request)
  local function delta(text)
    nefor.emit("completion.event", { request_id = request.id, event = "text_delta", text = text })
  end
  delta("Mock turn is in flight")
  local deadline = os.time() + 15
  repeat
    local release = io.open("release-provider", "r")
    if release then
      release:close()
      delta("Required delta at overflow")
      -- MAG loss, not a provider terminal, must settle this request.
      nefor.sleep(15000)
      return mock.error("Fixture provider timed out")
    end
    nefor.sleep(20)
  until os.time() >= deadline
  return mock.error("Fixture never released the provider")
end }
