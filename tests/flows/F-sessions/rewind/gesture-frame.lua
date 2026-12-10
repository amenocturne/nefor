return function(view)
  return function(state)
    if state.escape_count == 1 and state.escape_token ~= nil then
      -- Keep the first Escape marker cheap to paint inside the real gesture window.
      return tui.text { content = "Rewind fixture: first Escape armed" }
    end
    return view(state)
  end
end
