#!/usr/bin/env bash
set -euo pipefail
# Isolate Git boundaries and custom skill paths from both the checkout and home.
root="$NEFOR_FLOW_WORKSPACE/fixture"
mkdir -p "$root/project/launch" "$root/global"
for path in project/.custom/root-probe/SKILL.md project/launch/.custom/startup-probe/SKILL.md global/global-probe/SKILL.md \
  project/launch/project-a/.custom/alpha-probe/SKILL.md project/launch/project-b/.custom/beta-probe/SKILL.md \
  project/launch/project-a/AGENTS.md; do
  mkdir -p "$root/$(dirname "$path")"
  printf 'Disposable skill fixture\n' > "$root/$path"
done
cd "$root/project/launch"
for dir in .. project-a project-b; do git init -q "$dir"; done
mkdir -p project-a/sub project-a/other project-b/sub
printf 'launch-site payload\n' > initial.txt
printf 'alpha first payload\n' > project-a/sub/first.txt
printf 'alpha second payload\n' > project-a/other/second.txt
printf 'beta first payload\n' > project-b/sub/first.txt
printf 'polar violet petals\n' > attachment.txt
cp -R "${NEFOR_CONFIG_DIR:?}" "$root/config"
# Lua quoting via JSON string syntax (the fixture uses only ordinary paths).
printf 'return { skills_folders = { ".custom", %s } }\n' "$(jq -n --arg path "$root/global" '$path')" > "$root/config/config/local.lua"
export NEFOR_CONFIG_DIR="$root/config"
