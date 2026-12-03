local turn = 0
return function(frame)
    if frame.phase == "snapshot_end" then
        assert(frame.through == 0 and turn == 0)
        local result = nefor.engine.exec { "/bin/sh", "-c", [[
            : > "$1/entered"
            read -r answer < "$1/gate"
            printf '%s' "$answer"
        ]], "sh", gate_dir }
        assert(result.code == 0 and result.stdout == "release" and turn == 0)
        turn = 1
        local position, kind, reason = nefor.executor.append({kind = "fixture.after_block"})
        assert(position == 3, tostring(kind) .. ": " .. tostring(reason))
        assert(turn == 1)
    else
        assert(frame.phase == "live" and frame.position == turn)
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
