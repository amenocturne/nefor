// Leave the production coordinate and pin untouched; Git uses the local object
// database as a clone source. --no-local in the loader still uses upload-pack.
export function localLoaderGit(repo: string) {
  return {
    GIT_CONFIG_NOSYSTEM: "1",
    GIT_CONFIG_GLOBAL: "/dev/null",
    GIT_CONFIG_COUNT: "1",
    GIT_CONFIG_KEY_0: `url.${repo}.insteadOf`,
    GIT_CONFIG_VALUE_0: "https://github.com/amenocturne/nefor.git",
    GIT_ALLOW_PROTOCOL: "file",
  };
}

// The example's fixture hook (runtime/fixture.lua) installs da from a local
// directory instead of its pinned release.
export function localClassifierFixture(classifier: string) {
  return `return function(phase, value)
  if phase == "package-checkouts" then value.da = ${JSON.stringify(classifier)} end
  return value
end
`;
}
