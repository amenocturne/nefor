-- Prepended only to this flow's disposable chat composition by its launcher.
do
  local start = tui.start
  tui.start = function(spec)
    tui.start = start
    local view = spec.view
    spec.view = function(state)
      if state.escape_count == 1 and state.escape_token ~= nil then
        -- The input pump paints dirty state before routing the next key.
        -- Acknowledging in update would still leave the full transcript paint
        -- inside the real controller's 600 ms window. Paint only the marker
        -- while the first Escape is armed; don't change the controller state.
        return tui.text { content = "Rewind fixture: first Escape armed" }
      end
      return view(state)
    end
    return start(spec)
  end
end
