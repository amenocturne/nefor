-- Install what config/packages.lua names, and let `require` find the Lua in it.
--
-- nefor-pm does that. It is a plugin too, the first one, and comes with nefor. So we get
-- nefor by hand, the way a Neovim config gets lazy.nvim:

local function git(...)
  local _, err = nefor.engine.exec { "git", ... }
  if err then error(err, 0) end
end

local function download(url, commit)
  assert(commit and (#commit == 40 or #commit == 64),
    "This build has no full Git commit. Set NEFOR_DEV_DIR to a nefor checkout.")
  local folder = nefor.fs.data_root() .. "/plugins/amenocturne/nefor"
  local installed = folder .. "/.nefor-ref" -- nefor-pm looks there too
  if nefor.fs.read(installed) == commit then return folder end

  io.stderr:write("Downloading ", url, "\n")
  nefor.fs.remove_dir_all(folder)
  git("clone", url, folder)
  git("-C", folder, "checkout", "--quiet", commit)
  assert(nefor.fs.write_file(installed, commit))
  return folder
end

-- `checkouts` has the folders to use instead of downloads. Returns the folder of each package,
-- under its name in config/packages.lua. What goes wrong is raised.
return function(checkouts)
  local wanted = dofile(NEFOR_CONFIG_DIR .. "/config/packages.lua")(checkouts)
  local nefor_folder = checkouts.nefor or download(wanted.nefor[1], wanted.nefor.ref)
  package.path = nefor_folder .. "/plugins/nefor-pm/lua/?/init.lua;" .. package.path

  -- And now it gets the rest.
  local folders, err = require("nefor-pm").setup(wanted)
  if err then error(err, 0) end
  return folders
end
