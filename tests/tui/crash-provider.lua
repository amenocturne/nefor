require("libs.mock-provider").serve {
  respond = function()
    os.exit(77)
  end,
}
