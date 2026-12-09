local turn = 0
return function(frame)
    if frame.position == 1 then
        assert(frame.row.payload == "start" and turn == 0)
        local result = nefor.engine.exec { "/bin/sh", "-c", [[
            : > "$1/entered"
            read -r answer < "$1/gate"
            printf '%s' "$answer"
        ]], "sh", gate_dir }
        assert(result.code == 0 and result.stdout == "release" and turn == 0)
        turn = 1
        local position, err = nefor.engine.try_send_indexed("fixture.after_block")
        assert(position == 4 and err == nil)
        assert(turn == 1)
    else
        assert(frame.op == "entry" and frame.position == turn + 1)
        if turn <= 2 then
            assert(frame.row.payload == string.rep(tostring(turn), 256 * 1024))
        else
            assert(frame.row.payload == "confirmed")
            return true
        end
        turn = turn + 1
    end
    return false
end
