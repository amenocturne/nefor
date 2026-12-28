-- The packages this example needs. `ref` says which state of each one: a commit, a tag or a
-- branch. What is installed stays as it is until the ref here is another one.
--
-- `dev` is a folder to use instead of a download, such as a checkout you are working on.
-- init.lua says which.
local nefor_url = "https://github.com/amenocturne/nefor.git"
-- The commit this nefor was built from, so that its libraries and plugins always fit.
-- A release and a development build both end in -g<commit>. Without tags a release is just the commit.
local version = nefor.engine.version()
local nefor_commit = version:match("%-g(%x+)$") or version:match("^%x+$")
local da_version = "0.3.0"
local da_releases = {
  ["Darwin arm64"] = { "aarch64-apple-darwin", "04fd66aba05497c954e729b8e48c5eaf87d6319292bbf75cc3b4f7967078e053" },
  ["Linux aarch64"] = { "aarch64-unknown-linux-gnu", "0cdac8e2a4bc7488a7c4bb37ac1e475a7adabbb6b1b49156f76b2d11751b4503" },
  ["Linux x86_64"] = { "x86_64-unknown-linux-gnu", "06c71d7e18e9e7a9cc6027a641b400ff97e99f5900f4972eef214b77a07b2a1b" },
}

-- `da` comes as a finished program, so nobody needs a compiler for it. Asking for its version
-- shows that it runs on this machine.
local function build_da(package)
  local machine = assert(package:run { "uname", "-sm" }):gsub("\n", "")
  local release = da_releases[machine]
  if not release then return nil, "There is no finished da for " .. machine .. "." end
  local target, checksum = table.unpack(release)
  local url = "https://github.com/amenocturne/da/releases/download/v" .. da_version .. "/da-" .. target .. ".tar.gz"
  return package:run { "sh", "-eu", "-c", [=[
    curl -fsSL -o da.tar.gz "$1"
    if command -v sha256sum >/dev/null; then
      printf '%s  da.tar.gz\n' "$2" | sha256sum -c -
    else
      printf '%s  da.tar.gz\n' "$2" | shasum -a 256 -c -
    fi
    tar -xzf da.tar.gz --strip-components=1
    rm da.tar.gz
    test "$(bin/da --version)" = "da $3"
  ]=], "build-da", url, checksum, da_version }
end

return function(checkouts)
  return {
    -- nefor's Lua libraries. The programs are already installed.
    nefor = { nefor_url, ref = nefor_commit, dev = checkouts.nefor },
    ["basic-tools"] = { nefor_url, ref = nefor_commit, dev = checkouts.nefor, folder = "plugins/basic-tools" },
    mock = { nefor_url, ref = nefor_commit, dev = checkouts.nefor, folder = "plugins/mock" },
    openai = { nefor_url, ref = nefor_commit, dev = checkouts.nefor, folder = "plugins/openai" },
    chatgpt = { nefor_url, ref = nefor_commit, dev = checkouts.nefor, folder = "plugins/chatgpt" },
    ["tool-gate"] = { nefor_url, ref = nefor_commit, dev = checkouts.nefor, folder = "plugins/tool-gate" },
    -- The binary carries MAG’s core modules and language guide. The package
    -- adds Nefor’s workflow library and examples.
    ["mag-plugin"] = { nefor_url, ref = nefor_commit, dev = checkouts.nefor, folder = "plugins/mag" },
    da = { "https://github.com/amenocturne/da.git", ref = "v" .. da_version, build = build_da, dev = checkouts.da },
  }
end
