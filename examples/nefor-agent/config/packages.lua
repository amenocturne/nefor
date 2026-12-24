-- The packages this example needs, each pinned to an exact commit or tag.
-- The pins are the whole record of what is installed: there is no lock file.
-- Updating a package is changing its pin here. Packaging stamps the nefor
-- commit into its copy of this file.
--
-- Each package can be installed two ways: from its pinned remote, or from a
-- local directory used as it is (a checkout you are working on). `package`
-- below picks one; init.lua passes the local directories it wants used.
local nefor_commit = nil -- installed nefor commit
local nefor_layout = "distribution" -- installed executable layout
local nefor_repo = "https://github.com/amenocturne/nefor.git"
local mag_commit = "cad0763f2308546214f77e08d3c8ec7bd45651b4"
local da_version = "0.3.0"
local checksums = {
  ["Darwin/arm64"] = { "aarch64-apple-darwin", "04fd66aba05497c954e729b8e48c5eaf87d6319292bbf75cc3b4f7967078e053" },
  ["Linux/aarch64"] = { "aarch64-unknown-linux-gnu", "0cdac8e2a4bc7488a7c4bb37ac1e475a7adabbb6b1b49156f76b2d11751b4503" },
  ["Linux/x86_64"] = { "x86_64-unknown-linux-gnu", "06c71d7e18e9e7a9cc6027a641b400ff97e99f5900f4972eef214b77a07b2a1b" },
}

local function command(run, cwd, argv)
  local result = run(argv, cwd)
  if result.code ~= 0 then return nil, result end
  return true
end

local function build_da(dir, run)
  local system, arch = run({ "uname", "-s" }, dir), run({ "uname", "-m" }, dir)
  if system.code ~= 0 then return nil, system end
  if arch.code ~= 0 then return nil, arch end
  local platform = (system.stdout .. "/" .. arch.stdout):gsub("%s+$", ""):gsub("\n", "")
  local release = checksums[platform]
  if not release then return nil, "no prebuilt da binary for " .. platform end
  local url = "https://github.com/amenocturne/da/releases/download/v" .. da_version .. "/da-" .. release[1] .. ".tar.gz"
  return command(run, dir, { "sh", "-eu", "-c", [=[
    curl -fsSL -o da.tar.gz "$1"
    if command -v sha256sum >/dev/null; then
      printf '%s  da.tar.gz\n' "$2" | sha256sum -c -
    else
      printf '%s  da.tar.gz\n' "$2" | shasum -a 256 -c -
    fi
    mkdir -p bin
    tar -xzf da.tar.gz --strip-components=1 -C .
    rm da.tar.gz
    test "$(bin/da --version)" = "da $3"
  ]=], "build-da", url, release[2], da_version })
end

-- The local directory when one is given, otherwise the pinned remote.
local function package(pinned, checkout)
  if checkout and checkout ~= "" then return { name = pinned.name, path = checkout } end
  return pinned
end

return function(checkouts)
  return {
    executable_layout = nefor_layout,
    nefor = package({ name = "nefor", repo = nefor_repo, pin = { kind = "commit", value = nefor_commit } }, checkouts.nefor),
    mag = package({ name = "mag", repo = "https://github.com/amenocturne/mag.git", pin = { kind = "commit", value = mag_commit } }, checkouts.mag),
    da = package({ name = "da", repo = "https://github.com/amenocturne/da.git", pin = { kind = "tag", value = "v" .. da_version }, build = build_da }, checkouts.da),
  }
end
