local mock = require("libs.mock-provider")

-- Do not let the provider finish until real PTY submissions reached the bus.
local function until_submitted()
  local deadline = os.time() + 15
  repeat
    local release = io.open("release-provider", "r")
    if release then return release:close() end
    mock.sleep(20)
  until os.time() >= deadline
  error("No terminal submissions arrived during provider pressure")
end

local first = "Provider burst started"
return { chunk_codepoints = #first, respond = function(request)
  local user = request.messages[#request.messages].content
  if user == "Start the pressure turn" then
    -- Thirty-two more pieces come at once.
    return mock.text(first .. ("."):rep(32 * #first) .. "\n\nPressure turn answered.", { hold = until_submitted })
  end
  if user == "Queue copper\nQueue silver\nQueue gold" then
    return mock.text("All three terminal submissions answered.")
  end
  return mock.error("Unexpected pressure fixture input")
end }
