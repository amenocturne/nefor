local mock = require("libs.mock-provider")
return {
  respond = function()
    return mock.exit(77)
  end,
}
