# With NEFOR_DEV_DIR nefor's Lua comes from that folder as it is. It needs no Git history, and nothing
# is downloaded.
sources=$PWD/sources
mkdir "$sources"
git -C "$NEFOR_DEV_DIR" ls-files -z lua mag plugins | tar -C "$NEFOR_DEV_DIR" --null -cf - -T - | tar -xf - -C "$sources"
export NEFOR_DEV_DIR=$sources

nefor exec --one-shot --json 'Start the example' > answer.json
answers answer.json '. == "Startup turn answered."'
[[ ! -e $NEFOR_DATA_DIR/nefor-pm && ! -e $NEFOR_DATA_DIR/packages/nefor ]]

mv sources/plugins plugins
ends_with 2 nefor exec --one-shot 'Start the example' 2> error.txt
grep -Fq "nefor: filesystem: nefor.fs.list_dir(\"$sources/plugins\"):" error.txt
rm -r sources/lua
ends_with 2 nefor exec --one-shot 'Start the example' 2> error.txt
grep -Fq "nefor: package_bootstrap: cannot open $sources/lua/nefor-pm/init.lua:" error.txt
