local M = {}

function M.working_directory(cwd)
  return cwd and ("\n\n# Runtime Context\n\n## Working directory\n\n`" .. cwd .. "`") or ""
end

-- Append skills without changing the caller's options or section list.
function M.with_skills(mag_docs, skills_context)
  return function(base, opts)
    opts = opts or {}
    local skills = skills_context()
    if skills ~= "" then
      local composed_opts = {}
      for key, value in pairs(opts) do composed_opts[key] = value end
      local trailing = { table.unpack(opts.trailing_sections or {}) }
      trailing[#trailing + 1] = skills
      composed_opts.trailing_sections = trailing
      opts = composed_opts
    end
    return mag_docs:compose(base, opts)
  end
end

return M
