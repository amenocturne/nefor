-- Open a headless resume by importing the saved journal, as a TUI launch does.
return function(phase, value)
  if phase == "import-opening" then return true end
  return value
end
