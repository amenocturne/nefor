# With NEFOR_DEV_DIR nefor's Lua comes from that folder as it is. It needs no Git history, and nothing
# is downloaded.
sources=$PWD/sources
mkdir "$sources"
git -C "$NEFOR_DEV_DIR" ls-files -z lua mag plugins | tar -C "$NEFOR_DEV_DIR" --null -cf - -T - | tar -xf - -C "$sources"
export NEFOR_DEV_DIR=$sources

nefor exec --one-shot --json 'Start the example' > answer.json
answers answer.json '. == "Startup turn answered."'
[[ ! -e $NEFOR_DATA_DIR/plugins ]]

rm -r sources/plugins/openai
ends_with 2 nefor exec --one-shot 'Start the example' 2> error.txt
grep -Fxq "nefor: packages: Cannot install plugins/openai. There is no folder $sources/plugins/openai" error.txt
