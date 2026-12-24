local fs = nefor.fs

local function run(argv, cwd)
  local result = assert(nefor.engine.exec(argv, { cwd = cwd }))
  assert(result.code == 0, table.concat(argv, " ") .. " failed\n" .. result.stderr .. result.stdout)
  return result.stdout
end

local function checkout(repo, commit)
  assert(commit and (#commit == 40 or #commit == 64) and commit:match("^%x+$"), "Expected a full commit ID")
  local name = repo:match("([^/]+)$"):gsub("%.git$", "")
  local root = fs.data_root() .. "/plugins/" .. name .. "-" .. commit
  if not fs.is_dir(root) then
    print("Cloning " .. repo)
    run { "git", "clone", "--no-checkout", "--", repo, root }
  end
  run({ "git", "checkout", "--quiet", "--detach", commit, "--" }, root)
  local head = run({ "git", "rev-parse", "HEAD" }, root)
  assert(head:match("^%x+") == commit:lower(), "Not a commit: " .. commit)
  return root
end

local function prepare(plugin)
  local root = plugin.dev or checkout(plugin[1], plugin.commit)
  local folder = plugin.folder and root .. "/" .. plugin.folder or root
  assert(fs.is_dir(folder), "Missing plugin: " .. folder)

  -- Plugins share a checkout, but one successful build says nothing about the others.
  local built = folder .. "/.nefor-built"
  if not plugin.dev and plugin.build and not fs.exists(built) then
    print("Building " .. (plugin.folder or plugin[1]))
    run(plugin.build, root)
    local marker = assert(io.open(built, "w"))
    assert(marker:close())
  end
  return folder .. "/lua"
end

local function setup(plugins)
  local paths = {}
  for _, plugin in ipairs(plugins) do
    local lua = prepare(plugin)
    paths[#paths + 1] = lua .. "/?.lua"
    paths[#paths + 1] = lua .. "/?/init.lua"
  end
  paths[#paths + 1] = package.path
  package.path = table.concat(paths, ";")
end

return { setup = setup }
