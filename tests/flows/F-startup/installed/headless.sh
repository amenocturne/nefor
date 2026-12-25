# An unpacked release, with no checkout and no Rust: the first start gets nefor's Lua with Git, here from
# this repository, and then a turn works.
repo=$NEFOR_DEV_DIR
commit=$(git -C "$repo" rev-parse HEAD)
bun --no-env-file "$repo/tools/distribution.ts" "$CARGO_TARGET_DIR/debug" 'a release'
release="$PWD/a release"
agent="$release/share/nefor/examples/nefor-agent"

# The copy of the example that flows use, with the commit that a release names.
cp "$agent/config/packages.lua" "$NEFOR_CONFIG_DIR/config/"
unset NEFOR_DEV_DIR CARGO_TARGET_DIR CARGO_HOME RUSTUP_HOME
export GIT_CONFIG_COUNT=1 GIT_CONFIG_VALUE_0=https://github.com/amenocturne/nefor.git
from() { export GIT_CONFIG_KEY_0="url.$1.insteadOf"; }
export GIT_ALLOW_PROTOCOL=file

# Rust isn't there, and the example must not look for it.
mkdir bin
for command in git jq; do ln -s "$(command -v "$command")" bin/; done
export PATH="$PWD/bin:/usr/bin:/bin"

# When the download fails, Git's message is shown, and nothing half done is left.
from "$PWD/missing"
ends_with 2 "$release/bin/nefor" --prepare-packages 2> error.txt
grep -Fq "fatal: '$PWD/missing'" error.txt
[[ -z $(ls "$NEFOR_DATA_DIR/nefor-pm") && ! -e $NEFOR_DATA_DIR/packages ]]

from "$repo"
turn_with() { "$1" exec --one-shot --json 'Start the example' > answer.json 2> messages.txt; }
turn_with "$release/bin/nefor"
answers answer.json '. == "Startup turn answered."'
grep -Fxq "Installing nefor-pm at $commit" messages.txt
grep -Fxq 'Installing nefor' messages.txt
[[ $(git -C "$NEFOR_DATA_DIR/packages/nefor/commit-$commit" rev-parse HEAD) == "$commit" ]]

# Now it is installed: nothing is downloaded, also when nefor is a link, as Homebrew makes one.
from "$PWD/missing"
ln -s "$release/bin/nefor" bin/nefor
turn_with bin/nefor
answers answer.json '. == "Startup turn answered."'
! grep -Eq '^(Installing|Building) ' messages.txt || exit 1

# A program that is missing is named. One of the same name on PATH doesn't stand in for it.
mv "$release/share/nefor/plugins/basic-tools" bin/
ends_with 2 bin/nefor exec --one-shot 'Start the example' 2> error.txt
grep -Fq "nefor: nefor_executable_missing: Missing or non-executable Nefor binary $release/share/nefor/plugins/basic-tools." error.txt

# An example made for another version of nefor stops, and says so.
sed -i.old 's/^local compatible_engine = .*/local compatible_engine = "99.0.0"/' "$NEFOR_CONFIG_DIR/stock-init.lua"
ends_with 2 "$release/bin/nefor" --prepare-packages 2> error.txt
grep -Fq 'nefor: engine_version: This example needs engine 99.0.0; running ' error.txt
