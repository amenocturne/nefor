//! A config or library with a mistake in it.

use super::{run_plain, ConfigError, RunError};

#[test]
fn every_kind_of_callback_that_raises_is_reported_on_the_bus_and_the_rest_goes_on() {
    let ended = run_plain(
        r#"
          local reports, finishing = {}, false
          nefor.bus.on_event("actor.handler_failed", function(row)
            local message = nefor.json.decode(row.payload)
            assert(row.origin == "step" and row.target == nil and message.type == "event" and message.from == "lua-executor")
            reports[#reports + 1] = message.body.message:match("^[^\n]*")
            if #reports < 7 or finishing then return end
            finishing = true
            -- One more would have come by then.
            nefor.process.after(100, function()
              table.sort(reports)
              local file <close> = assert(io.open(NEFOR_CONFIG_DIR .. "/reports", "w"))
              file:write(table.concat(reports, "\n"))
              file:close()
              nefor.engine.exit(0)
            end)
          end)
          -- A reader of reports that raises is not reported, or it would never end.
          nefor.bus.on_event("actor.handler_failed", function() error("about a report") end)

          nefor.bus.on_event("start", function() error("event\255", 0) end)
          nefor.bus.on_entry(function(row) if row.payload:find("start", 1, true) then error("entry", 0) end end)
          nefor.engine.send('{"body":{"kind":"start"}}')
          nefor.engine.defer(function() error("defer", 0) end)
          nefor.process.after(1, function() error("timer", 0) end)
          assert(nefor.spawn {
            command = { "/bin/sh", "-c", "echo out; echo err >&2" },
            on_stdout = function() error("stdout", 0) end,
            on_stderr = function() error("stderr", 0) end,
            on_exit = function() error(("é"):rep(2000), 0) end,
          })
        "#,
        &[],
    );
    assert_eq!(ended.code, 0);
    let reports = ended.read("reports");
    let mut reports: Vec<_> = reports.lines().collect();
    let long = reports.pop().unwrap();
    assert_eq!(
        reports,
        [
            "defer",
            "entry",
            "event\u{fffd}",
            "stderr",
            "stdout",
            "timer"
        ]
        .map(|text| format!("runtime error: {text}"))
    );
    assert!(long.starts_with("runtime error: éé"), "{long}");
    assert!(long.ends_with("… (see engine log)"), "{long}");
    assert!((2_000..2_100).contains(&long.len()), "{}", long.len());
}

#[test]
fn a_config_that_cannot_run_says_where_the_mistake_is() {
    for (init, what) in [
        ("local x = 1\nx =", "init.lua:2: unexpected symbol"),
        (
            "local x = 1\nno_such_function()",
            "init.lua:2: attempt to call a nil value",
        ),
        ("error({ 'a table' })", "table"),
    ] {
        let ended = run_plain(init, &[]);
        let Err(RunError::Config(error @ ConfigError::Raised(_))) = &ended.executor else {
            panic!("{:?}", ended.executor);
        };
        let error = error.to_string();
        assert!(error.starts_with("init.lua execution failed: "), "{error}");
        assert!(error.contains(what), "{error}");
    }
}

#[test]
fn a_config_that_exits_in_init_runs_nothing_afterwards() {
    let ended = run_plain(
        r#"
          nefor.engine.send("a row")
          nefor.bus.on_entry(function() os.exit(9) end, 1)
          nefor.engine.defer(function() os.exit(9) end)
          nefor.engine.exit(17)
        "#,
        &[],
    );
    assert_eq!(ended.code, 17);
    ended.executor.unwrap();
}
