-- Only one question at a time. A short-lived reader waits for its
-- answer while the other processes and the graph can carry on.
return function(answer)
  local line
  local prompt, err = nefor.spawn {
    command = { "sh", "-c", [[IFS= read -r line <&3 && printf '%s\n' "$line"]] },
    on_stdout = function(text) line = text end,
    on_exit = function()
      if line then answer(line) else answer(nil, "No answer received on standard input.") end
    end,
  }
  if not prompt then answer(nil, err) end
end
