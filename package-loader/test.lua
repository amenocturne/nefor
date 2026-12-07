return function(load, host, scratch)
  local run = host.run
  local function command(cwd, ...)
    local result = assert(run({ ... }, cwd))
    assert(result.code == 0, result.stderr)
    return (result.stdout:gsub("\n$", ""))
  end
  local function write(path, text)
    local file = assert(io.open(path, "w"))
    assert(file:write(text))
    assert(file:close())
  end
  local function read(path)
    local file = assert(io.open(path))
    local content = assert(file:read("*a"))
    assert(file:close())
    return content
  end
  local repo = scratch .. "/source repo"
  command(nil, "git", "init", "-b", "fixture", repo)
  command(repo, "git", "config", "user.name", "Fixture")
  command(repo, "git", "config", "user.email", "fixture@example.invalid")
  command(repo, "mkdir", "lua", "mag")
  write(repo .. "/lua/example.lua", "return 'first'\n")
  write(repo .. "/mag/example.mag", "artifact(1)\n")
  write(repo .. "/build.sh", [[set -eu
mkdir bin
printf '#!/bin/sh\nprintf built' > bin/example
chmod +x bin/example
]])
  write(repo .. "/fail.sh", [[mkdir bin
printf 'build output\n'
printf 'partial build\n' >&2
exit 23
]])
  command(repo, "git", "add", ".")
  command(repo, "git", "commit", "-m", "First")
  local commit = command(repo, "git", "rev-parse", "HEAD")
  command(repo, "git", "tag", "-a", "release/V1", "-m", "Pinned release")
  write(repo .. "/lua/example.lua", "return 'newer'\n")
  command(repo, "git", "commit", "-am", "Second revision")
  local newer_commit = command(repo, "git", "rev-parse", "HEAD")
  write(repo .. "/lua/example.lua", "return 'branch tip'\n")
  command(repo, "git", "commit", "-am", "Newer branch tip")
  command(repo, "git", "branch", "release/V1")
  command(repo, "git", "branch", "branch-only")
  write(repo .. "/lua/example.lua", "return 'dirty dev'\n")
  write(repo .. "/bin", "not a directory\n")
  local before = command(repo, "git", "status", "--porcelain")

  local root = scratch .. "/installs"
  local progress, calls = {}, 0
  host.progress = function(line) progress[#progress + 1] = line end
  host.run = function(argv, cwd)
    calls = calls + 1
    return run(argv, cwd)
  end
  local name = "Example-Package"
  local commit_spec = { name = name, repo = repo, pin = { kind = "commit", value = commit },
    build = { "sh", "./build.sh" } }
  local tag_spec = { name = "tag", repo = repo, pin = { kind = "tag", value = "release/V1" } }
  local dev_spec = { name = "dev", path = repo, build = function() error("a local directory must not build") end }
  local specs = { commit_spec, tag_spec, dev_spec }
  local packages, err = load(root, specs, host)
  assert(packages, err and err.message)
  local built, tagged, dev = table.unpack(packages)
  assert(built.name == name and tagged.name == "tag" and dev.name == "dev")
  for _, pkg in ipairs({ built, tagged }) do
    assert(command(pkg.path, "git", "rev-parse", "HEAD") == commit)
    assert(pkg.roots.lua == pkg.path .. "/lua" and pkg.roots.mag == pkg.path .. "/mag")
    assert(assert(loadfile(pkg.roots.lua .. "/example.lua"))() == "first")
  end
  assert(built.roots.bin == built.path .. "/bin")
  assert(command(nil, built.roots.bin .. "/example") == "built")
  assert(read(tagged.roots.mag .. "/example.mag") == "artifact(1)\n")
  assert(tagged.roots.bin == nil)
  assert(dev.path == repo and dev.roots.lua == repo .. "/lua" and dev.roots.bin == nil)
  assert(assert(loadfile(dev.roots.lua .. "/example.lua"))() == "dirty dev")
  assert(command(repo, "git", "status", "--porcelain") == before)
  assert(table.concat(progress, "\n") ==
    "Installing " .. name .. "\nBuilding " .. name .. "\nInstalling tag")

  command(repo, "git", "tag", "-f", "release/V1", "HEAD")
  calls, progress = 0, {}
  local again = assert(load(root, specs, host))
  assert(calls == 0 and again[1].path == built.path and again[2].path == tagged.path and again[3].path == repo)
  assert(command(again[2].path, "git", "rev-parse", "HEAD") == commit)
  assert(#progress == 0)

  commit_spec.pin.value = newer_commit
  local repinned = assert(load(root, { commit_spec }, host))[1]
  assert(repinned.name == name and repinned.path ~= built.path)
  assert(command(repinned.path, "git", "rev-parse", "HEAD") == newer_commit)
  assert(assert(loadfile(repinned.roots.lua .. "/example.lua"))() == "newer")

  commit_spec.pin.value = commit
  calls, progress = 0, {}
  local restored = assert(load(root, { commit_spec }, host))[1]
  assert(calls == 0 and #progress == 0 and restored.path == built.path)
  assert(command(restored.path, "git", "rev-parse", "HEAD") == commit)
  assert(assert(loadfile(restored.roots.lua .. "/example.lua"))() == "first")

  local function fails(spec, code, ...)
    calls, progress = 0, {}
    local value, failure = load(root, { spec }, host)
    assert(value == nil and type(failure) == "table")
    assert(failure.code == code and type(failure.message) == "string")
    for key in pairs(failure) do assert(key == "code" or key == "message", key) end
    for _, detail in ipairs({ ... }) do
      assert(failure.message:find(detail, 1, true), failure.message)
    end
  end

  fails({ repo = repo, pin = commit_spec.pin }, "spec", "non-empty name")
  assert(calls == 0 and #progress == 0)
  fails({ name = "no-pin", repo = repo }, "spec", "no-pin", "full commit ID or an exact tag name")
  assert(calls == 0 and #progress == 0 and host.fs.kind(root .. "/no-pin") == "missing")
  fails({ name = "no-pin-value", repo = repo, pin = { kind = "commit" } }, "spec", "no-pin-value", "pin")
  assert(calls == 0 and #progress == 0)

  local function install_fails(spec, code, ...)
    fails(spec, code, spec.name, ...)
    assert(command(root .. "/" .. spec.name, "ls", "-A") == "")
  end
  local missing_repo = { name = "missing-repo", repo = scratch .. "/missing", pin = commit_spec.pin }
  install_fails(missing_repo, "git", "clone", "exit code", "fatal:", missing_repo.repo)
  assert(table.concat(progress, "\n") == "Installing missing-repo")
  local missing_tag = { name = "missing-tag", repo = repo, pin = { kind = "tag", value = "branch-only" } }
  install_fails(missing_tag, "git", "find tag refs/tags/branch-only", "exit code", "fatal:")

  local bad_build = { name = "retry", repo = repo, pin = commit_spec.pin, build = { "sh", "./fail.sh" } }
  install_fails(bad_build, "build", "build command", "exit code 23", "partial build", "build output")
  assert(table.concat(progress, "\n") == "Installing retry\nBuilding retry")
  bad_build.build = function() return nil, "callback failed" end
  install_fails(bad_build, "build", "build callback", "callback failed")
  bad_build.build = commit_spec.build
  assert(assert(load(root, { bad_build }, host))[1].roots.bin)
end
