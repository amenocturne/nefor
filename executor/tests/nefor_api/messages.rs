//! `nefor.engine.send` and its relatives, and `nefor.bus`.

use super::run;

#[test]
fn every_way_to_send_appends_a_row_that_readers_get() {
    run(r##"
      local engine, got = nefor.engine, {}
      nefor.bus.on_entry(function(row, position)
        assert(row.ts:match("^%d%d%d%d%-%d%d%-%d%dT%d%d:%d%d:%d%d%.%d%d%dZ$"))
        got[#got + 1] = ("%d %s %s %s"):format(position, row.origin, row.target, row.payload)
        if position < 7 then return end
        assert(table.concat(got, "|") == '1 step nil plain|2 step peer   {"raw": "ø"}  \0tail|3 step nil |4 step x indexed|'
          .. "5 saved nil first|6 engine y last|7 step nil end", table.concat(got, "|"))
        finish()
      end)
      assert(select("#", engine.send("plain")) == 0)
      engine.send('  {"raw": "ø"}  \0tail\n', "peer")
      local ok, err = engine.try_send("", nil)
      assert(ok == true and err == nil)
      ok, err = engine.try_send_indexed("indexed", "x", "ignored")
      assert(ok == 4 and err == nil)
      ok, err = engine.publish {
        { ts = engine.now(), origin = "saved", payload = "first" },
        { ts = engine.now(), origin = "engine", target = "y", payload = "last" },
      }
      assert(ok == 6 and err == nil)
      assert(engine.publish {} == 6)
      engine.send("end")
    "##);
}

#[test]
fn a_message_with_a_newline_inside_is_refused_and_not_sent() {
    run(r#"
      local engine = nefor.engine
      nefor.bus.on_entry(function(row, position) assert(position == 1 and row.payload == "fine"); finish() end)
      for _, try in ipairs { engine.try_send, engine.try_send_indexed, engine.check_frame } do
        local ok, err = try("a\nb\n", "peer")
        assert(ok == nil and err.code == "invalid_framing" and err.message == "invalid_framing: embedded LF")
      end
      local ok, err = pcall(engine.send, "a\nb")
      assert(not ok and tostring(err):find("invalid_framing", 1, true))
      ok, err = engine.check_frame("fine\n")
      assert(ok == true and err == nil)
      engine.send("fine")
    "#);
}

#[test]
fn a_wrong_argument_raises_and_says_which() {
    run(r#"
      local engine, bus = nefor.engine, nefor.bus
      for message, call in pairs {
        ["nefor.engine.send: payload required"] = { engine.send },
        ["nefor.engine.try_send: payload must be a string (got integer)"] = { engine.try_send, 12 },
        ["nefor.engine.try_send_indexed: target must be a string or nil (got boolean)"] = { engine.try_send_indexed, "x", false },
        ["nefor.engine.check_frame: a name must not be empty"] = { engine.check_frame, "x", "" },
        ["publish expects a dense array"] = { engine.publish, { [2] = {} } },
        ["nefor.engine.defer: callback must be a function"] = { engine.defer, "x" },
        ["nefor.bus.on_event: pattern must be a string (got integer)"] = { bus.on_event, 42, print },
        ["nefor.bus.on_event: handler must be a function (got nil)"] = { bus.on_event, "x" },
        ["bus positions start at 1"] = { bus.on_entry, print, 0 },
      } do
        local ok, err = pcall(table.unpack(call))
        assert(not ok and tostring(err):find(message, 1, true), tostring(err))
      end
      assert(not pcall(engine.exit, "soon"))
      finish()
    "#);
}

#[test]
fn a_batch_with_a_wrong_row_is_refused_as_a_whole() {
    run(r#"
      local good = { ts = "now", origin = "step", payload = "x" }
      assert(nefor.engine.check_log_entry(good) == true)
      for _, wrong in ipairs { false, {}, { ts = "now", origin = "step", payload = 42 }, { ts = "now", origin = "", payload = "x" } } do
        local ok, err = nefor.engine.check_log_entry(wrong)
        assert(ok == nil and err.code == "invalid_log_entry" and #err.message > 0)
        local position, failure = nefor.engine.publish { good, wrong }
        assert(position == nil and failure.code == err.code and failure.message == err.message)
      end
      assert(nefor.engine.publish {} == 0)
      finish()
    "#);
}

#[test]
fn on_event_picks_messages_by_kind_and_a_star_ends_a_prefix() {
    run(r#"
      local got = {}
      nefor.engine.send('{"body":{"kind":"chat.before"}}')
      for _, pattern in ipairs { "chat.input", "chat.*", "*", "ch*t.input" } do
        nefor.bus.on_event(pattern, function(row) got[#got + 1] = pattern .. "=" .. nefor.json.decode(row.payload).body.kind end)
      end
      for _, kind in ipairs { "chat.input", "chat.", "chat", "chat.input.x", "" } do
        nefor.engine.send(nefor.json.encode { body = { kind = kind } })
      end
      for _, no_kind in ipairs { "not json", "[1]", '{"body":{}}', '{"body":{"kind":7}}', '{"body":"chat.input"}' } do
        nefor.engine.send(no_kind)
      end
      nefor.engine.defer(function()
        local all = table.concat(got, " ")
        assert(all == "chat.input=chat.input chat.*=chat.input *=chat.input chat.*=chat. *=chat. *=chat "
          .. "chat.*=chat.input.x *=chat.input.x *=", all)
        finish()
      end)
    "#);
}

#[test]
fn a_reader_starts_where_it_asks_to_and_misses_nothing_in_between() {
    run(r#"
      local seen = {}
      local function reader(name) return function(row, position)
        seen[name] = (seen[name] or "") .. row.payload .. (position or "")
      end end
      nefor.engine.send("a")
      nefor.engine.send("b")
      assert(nefor.bus.on_entry(reader("from the start"), 1) == 2)
      assert(nefor.bus.on_entry(reader("from now")) == 2)
      assert(nefor.bus.on_entry(reader("later"), 4) == 2)
      nefor.engine.send("c")
      nefor.engine.defer(function()
        -- The second read row is on its way, and this reader still gets it once.
        nefor.engine.send("d")
        assert(nefor.bus.on_entry(reader("late, from the start"), 1) == 4)
        assert(nefor.bus.on_entry(reader("late, from now")) == 4)
        nefor.engine.defer(function()
          assert(seen["from the start"] == "a1b2c3d4")
          assert(seen["from now"] == "c3d4")
          assert(seen["later"] == "d4")
          assert(seen["late, from the start"] == "a1b2c3d4")
          assert(seen["late, from now"] == nil)
          finish()
        end)
      end)
    "#);
}

#[test]
fn a_reader_of_old_rows_does_not_wait_for_a_new_one() {
    run(r#"
      nefor.engine.send("old")
      nefor.engine.defer(function()
        nefor.bus.on_entry(function(row) assert(row.payload == "old"); finish() end, 1)
      end)
    "#);
}

#[test]
fn a_reader_added_while_rows_are_read_catches_up_by_itself() {
    // What init.lua sent is one batch, and a batch goes to those who are there.
    run(r#"
      local seen, added = {}, false
      nefor.bus.on_entry(function(row)
        seen[#seen + 1] = row.payload
        if not added then
          added = true
          nefor.bus.on_entry(function(old, position) seen[#seen + 1] = old.payload .. position end, 1)
        end
        row.payload = "changed"
      end)
      nefor.engine.send("a")
      nefor.engine.send("b")
      nefor.engine.defer(function()
        assert(table.concat(seen, " ") == "a b a1 b2", table.concat(seen, " "))
        finish()
      end)
    "#);
}
