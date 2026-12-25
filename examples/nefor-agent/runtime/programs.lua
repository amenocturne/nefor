-- Where nefor's programs are. Every way to install nefor puts them beside the engine, which is
-- running already. Returns their paths by name, or an error that names one that is missing.
return function(names)
  local folder = assert(nefor.engine.executable()):match("^(.*)/")
  local paths = {}
  for _, name in ipairs(names) do
    paths[name] = folder .. "/" .. name
    if not nefor.fs.is_executable(paths[name]) then
      return nil, { code = "missing_program",
        message = "There is no program " .. paths[name] .. ". Install nefor again, with all of its programs." }
    end
  end
  return paths
end
