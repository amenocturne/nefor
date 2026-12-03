return {
    function(dir)
        local out = assert(io.open(dir .. '/configured', 'a'))
        out:write('configured\n')
        assert(out:close())
    end,
}
