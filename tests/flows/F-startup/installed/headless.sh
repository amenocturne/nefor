# An unpacked release, with no checkout and no Rust: the first start gets nefor's Lua with Git, here from
# this repository, and then a turn works.
repo=$NEFOR_DEV_DIR
commit=$(git -C "$repo" rev-parse HEAD)
bun --no-env-file "$repo/distribution/assemble.ts" "$CARGO_TARGET_DIR/debug" 'a release'
release="$PWD/a release"
export GIT_ALLOW_PROTOCOL=file

# The doorman starts the same provider from a checkout and from a release.
cp -R "$repo/examples/doorman" door
cp "$NEFOR_FLOW_DIR/doorman.lua" door/init.lua
mkdir door-data
doorman() { PATH="$1:$PATH" NEFOR_DATA_DIR="$PWD/door-data" door/start.sh model; }
doorman "$CARGO_TARGET_DIR/debug"

unset NEFOR_DEV_DIR CARGO_TARGET_DIR CARGO_HOME RUSTUP_HOME
export GIT_CONFIG_COUNT=1 GIT_CONFIG_VALUE_0=https://github.com/amenocturne/nefor.git
from() { export GIT_CONFIG_KEY_0="url.$1.insteadOf"; }

# Rust isn't there, and the example must not look for it.
mkdir bin
for command in git jq; do ln -s "$(command -v "$command")" bin/; done
export PATH="$PWD/bin:/usr/bin:/bin"

# When the download fails, Git's message is shown.
from "$PWD/missing"
ends_with 2 "$release/bin/nefor" --prepare-packages 2> error.txt
grep -Fq "fatal: '$PWD/missing'" error.txt

from "$repo"
turn_with() { "$1" exec --one-shot --json 'Start the example' > answer.json 2> messages.txt; }
turn_with "$release/bin/nefor"
answers answer.json '. == "Startup turn answered."'
grep -Fxq "Downloading https://github.com/amenocturne/nefor.git" messages.txt
installed=$NEFOR_DATA_DIR/plugins/amenocturne/nefor
[[ $(git -C "$installed" rev-parse HEAD) == "$commit" ]]

programs="$release/share/nefor/plugins"
doorman "$programs"
[[ $(git -C door-data/plugins/amenocturne/nefor rev-parse HEAD) == "$commit" ]]

# Now it is installed: nothing is downloaded, also when nefor is a link, as Homebrew makes one.
from "$PWD/missing"
ln -s "$release/bin/nefor" bin/nefor
turn_with bin/nefor
answers answer.json '. == "Startup turn answered."'
! grep -Eq '^(Downloading|Building) ' messages.txt || exit 1

# A program that is missing is named. One of the same name on PATH doesn't stand in for it.
mv "$release/share/nefor/plugins/basic-tools" bin/
ends_with 2 bin/nefor exec --one-shot 'Start the example' 2> error.txt
grep -Fq "nefor: missing_program: There is no program $release/share/nefor/plugins/basic-tools." error.txt

# What is installed for another version of nefor is replaced.
from "$repo"
git -C "$installed" checkout -q HEAD^
echo "of another version" > "$installed/.nefor-ref"
"$release/bin/nefor" --prepare-packages 2> messages.txt
grep -Fxq "Downloading https://github.com/amenocturne/nefor.git" messages.txt
[[ $(git -C "$installed" rev-parse HEAD) == "$commit" ]]

mv "$programs/openai-provider" bin/
ends_with 2 doorman "$programs" 2> error.txt
grep -Fq "There is no program $programs/openai-provider" error.txt
