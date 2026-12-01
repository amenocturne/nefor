local mock = require("libs.mock-provider")

local function burst(id, first)
  for i = 1, 16 do
    nefor.emit("completion.event", {
      request_id = id, event = "text_delta", text = i == 1 and first or ".",
    })
  end
end

mock.serve { respond = function(request)
  local user = request.messages[#request.messages].content
  if user == "Start the pressure turn" then
    burst(request.id, "Provider burst started")
    -- Do not let the provider finish until real PTY submissions reached the bus.
    local deadline = os.time() + 15
    repeat
      local release = io.open("release-provider", "r")
      if release then
        release:close()
        burst(request.id, ".")
        return mock.text("Pressure turn answered.")
      end
      nefor.sleep(20)
    until os.time() >= deadline
    return mock.error("No terminal submissions arrived during provider pressure")
  end
  if user == "Queue copper\nQueue silver\nQueue gold" then
    return mock.text("All three terminal submissions answered.")
  end
  return mock.error("Unexpected pressure fixture input")
end }
