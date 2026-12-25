-- Asks Git which repository a folder is in: `done(root)`, without a root if it is in none, or
-- `done(nil, err)` if Git can't say.

-- Git has the same exit code for a folder that is in no repository and for one that it refuses
-- to look at, such as somebody else's. Only the words tell them apart, so they have to be
-- English (LC_ALL below).
local function in_no_repository(message)
  return message == "fatal: not a git repository (or any of the parent directories): .git"
    or message:find("^fatal: not a git repository %(or any parent up to mount point /[^\n]*%)\n"
      .. "Stopping at filesystem boundary %(GIT_DISCOVERY_ACROSS_FILESYSTEM not set%)%.$") ~= nil
end

return function(folder, done)
  local printed, errors = {}, {}
  local child, problem = nefor.spawn {
    command = { "env", "-u", "LANGUAGE", "LC_ALL=C", "git", "-C", folder, "rev-parse", "--show-toplevel" },
    on_stdout = function(line) printed[#printed + 1] = line end,
    on_stderr = function(line) errors[#errors + 1] = line end,
    on_exit = function(code)
      if code == 0 then return done(table.concat(printed, "\n")) end
      local message = table.concat(errors, "\n")
      if in_no_repository(message) then return done(nil) end
      done(nil, { kind = "git_query", message = message })
    end,
  }
  if not child then done(nil, { kind = "git_query", message = problem }) end
end
