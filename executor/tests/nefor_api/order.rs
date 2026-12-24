//! What runs when: rows before deferred work, a program's output before its
//! exit, and nothing inside something else.

use super::run;

#[test]
fn deferred_work_waits_for_all_that_the_rows_before_it_caused() {
    run(r#"
      local seen = {}
      nefor.bus.on_entry(function(row)
        seen[#seen + 1] = row.payload
        local n = tonumber(row.payload)
        if n and n < 20 then nefor.engine.send(tostring(n + 1)) end
      end)
      local function deferred(name, after)
        return function() seen[#seen + 1] = name; if after then after() end end
      end
      nefor.engine.defer(deferred("first", function()
        nefor.engine.send("sent by the first")
        nefor.engine.defer(deferred("third", function()
          local want = {}
          for n = 1, 20 do want[n] = tostring(n) end
          for _, name in ipairs { "first", "sent by the first", "second", "third" } do want[#want + 1] = name end
          assert(table.concat(seen, "|") == table.concat(want, "|"), table.concat(seen, "|"))
          finish()
        end))
      end))
      nefor.engine.defer(deferred("second"))
      nefor.engine.send("1")
      assert(#seen == 0, "nothing runs inside init.lua")
    "#);
}

#[test]
fn a_programs_last_line_and_what_it_caused_come_before_its_exit() {
    run(r#"
      local read
      nefor.bus.on_entry(function(row) read = row.payload end)
      assert(nefor.spawn {
        command = { "/bin/sh", "-c", "echo one; echo two; printf last; exit 19" },
        on_stdout = function(line) nefor.engine.send(line); assert(read ~= line, "a reader ran inside a callback") end,
        on_exit = function(code) assert(code == 19 and read == "last"); finish() end,
      })
    "#);
}

#[test]
fn a_timer_finds_all_read_that_was_sent_before_it_was_due() {
    run(r#"
      local rows = 0
      nefor.bus.on_entry(function() rows = rows + 1 end)
      nefor.engine.defer(function()
        nefor.process.after(1, function() assert(rows == 500, rows); finish() end)
        for _ = 1, 500 do nefor.engine.send("row") end
        -- It is due before Lua is free again.
        nefor.engine.exec { "/bin/sleep", "0.05" }
      end)
    "#);
}

#[test]
fn a_timer_gets_its_turn_while_every_row_brings_the_next() {
    run(r#"
      local rows, fired = 0, false
      nefor.bus.on_entry(function()
        rows = rows + 1
        if not fired and rows < 200000 then nefor.engine.send("next") end
      end)
      nefor.engine.send("next")
      nefor.process.after(20, function()
        fired = true
        assert(rows < 200000, "it waited for the end of the flood")
        finish()
      end)
    "#);
}

#[test]
fn deferred_work_that_defers_more_does_not_hold_up_a_timer() {
    run(r#"
      nefor.process.after(1, finish)
      local function again() nefor.engine.defer(again) end
      again()
    "#);
}

#[test]
fn many_due_timers_do_not_hold_up_deferred_work() {
    run(r#"
      local fired, before = 0, nil
      for _ = 1, 100 do
        nefor.process.after(1, function()
          fired = fired + 1
          if fired == 100 then assert(before and before < 50, before); finish() end
        end)
      end
      nefor.engine.defer(function() before = fired end)
      -- They are due before Lua is free.
      nefor.engine.exec { "/bin/sleep", "0.05" }
    "#);
}

#[test]
fn a_canceled_timer_does_not_fire_also_when_it_was_already_due() {
    run(r#"
      local fired = {}
      local first, second
      local function timer(name, other) return function() fired[#fired + 1] = name; other()() end end
      nefor.process.after(500, function() fired[#fired + 1] = "never" end)()
      first = nefor.process.after(1, timer("first", function() return second end))
      second = nefor.process.after(1, timer("second", function() return first end))
      -- Both are due before Lua is free again.
      nefor.engine.exec { "/bin/sleep", "0.05" }
      nefor.process.after(600, function() assert(#fired == 1, table.concat(fired, " ")); finish() end)
    "#);
}

#[test]
fn a_program_can_write_while_lua_stands_still_and_loses_nothing() {
    run(r#"
      local BIG, seen = 256 * 1024, 0
      assert(nefor.spawn {
        command = { "/bin/sh", "-c", ([[
          for i in 0 1 2; do head -c %d /dev/zero | tr '\0' $i; echo; done; : > "$0/wrote"]]):format(BIG), dir },
        on_stdout = function(line)
          assert(line == tostring(seen):rep(BIG), "line " .. seen .. " changed")
          seen = seen + 1
        end,
        on_exit = function(code) assert(code == 0 and seen == 3); finish() end,
      })
      -- The program ends its writes only if the engine takes them meanwhile.
      local waited = nefor.engine.exec { "/bin/sh", "-c", [[
        for i in $(seq 1 500); do test -e "$0/wrote" && exit 0; sleep 0.01; done; exit 1]], dir }
      assert(waited.code == 0 and seen == 0)
    "#);
}
