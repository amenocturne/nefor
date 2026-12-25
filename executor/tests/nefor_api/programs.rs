//! `nefor.spawn`, `nefor.engine.exec` and `connect_unix_lines`.

use std::{
    io::{Read, Write},
    os::unix::net::UnixListener,
};

use super::{run, run_plain, PRELUDE};

#[test]
fn a_program_gets_lines_and_its_output_comes_line_by_line() {
    run(r#"
      local out, errors, child = {}, {}, nil
      child = assert(nefor.spawn {
        command = { "/bin/sh", "-c", [[cat; printf 'end' ; printf 'e1\n\ne\377' >&2; exit 7]] },
        on_stdout = function(line, more) assert(more == nil); out[#out + 1] = line end,
        on_stderr = function(line, more) assert(more == nil); errors[#errors + 1] = line end,
        on_exit = function(code)
          assert(code == 7)
          assert(table.concat(out, "|") == " Ж\0raw ||two\r|end", table.concat(out, "|"))
          assert(table.concat(errors, "|") == "e1||e\u{fffd}", table.concat(errors, "|"))
          local ok, err = child:write("after exit")
          assert(ok == nil and err.code == "unavailable")
          finish()
        end,
      })
      for _, line in ipairs { " Ж\0raw \n", "", "two\r" } do
        local ok, err = child:write(line)
        assert(ok == true and err == nil)
      end
      local ok, err = child:write("a\nb")
      assert(ok == nil and err.code == "invalid_framing" and #err.message > 0)
      ok, err = child:close()
      assert(ok == true and err == nil)
      ok, err = child:write("late")
      assert(ok == nil and err.code == "unavailable" and #err.message > 0)
    "#);
}

#[test]
fn programs_from_one_file_have_handles_of_their_own() {
    run(r#"
      local a, b, c
      local function start(on_exit)
        return assert(nefor.spawn { command = { "/bin/sh", "-c", "read -r code; exit $code" }, on_exit = on_exit })
      end
      a = start(function(code) assert(code == 4); assert(c:kill()) end)
      b = start(function(code) assert(code == 3); assert(a:write("4")) end)
      c = start(function(code) assert(code == 137); finish() end)
      assert(b:write("3"))
    "#);
}

#[test]
fn a_wrong_command_or_option_raises_and_a_missing_program_is_returned() {
    run(r#"
      for _, options in ipairs {
        { command = {} }, { command = { "" } }, { command = { "sh", false } }, { command = { "sh", nil, "x" } },
        { command = { "sh" }, on_exit = 42 }, { command = { "sh" }, on_stdin = print }, {},
      } do
        assert(not pcall(nefor.spawn, options))
      end
      local child, err = nefor.spawn { command = { "/no/such/program" } }
      assert(child == nil and err:find("/no/such/program", 1, true))
      finish()
    "#);
}

#[test]
fn exec_returns_what_the_program_wrote_and_how_it_ended() {
    run(r#"
      local exec = nefor.engine.exec
      local result, err = exec { "/bin/sh", "-c", "printf 'hello %s' \"$1\"", "sh", "a b" }
      assert(result.code == 0 and result.stdout == "hello a b" and result.stderr == "" and err == nil)
      result, err = exec { "/bin/sh", "-c", [[printf '\377'; printf failure >&2; exit 7]] }
      assert(result.code == 7 and result.stdout == "\255" and result.stderr == "failure")
      assert(err:find("exited 7", 1, true) and err:find("failure", 1, true))
      result, err = exec { "/bin/sh", "-c", "kill -TERM $$" }
      assert(result.code == nil and result.signal == 15 and err ~= nil)
      finish()
    "#);
}

#[test]
fn exec_says_whether_the_program_or_its_folder_is_missing() {
    run(r#"
      local result, err = nefor.engine.exec { "/no/such/program" }
      assert(result == nil and err:find("spawn failed for /no/such/program", 1, true))
      result, err = nefor.engine.exec({ "/bin/sh" }, { cwd = "/no/folder" })
      assert(result == nil and err == "spawn failed for /bin/sh: there is no folder /no/folder to run it in", err)
      assert(not pcall(nefor.engine.exec, {}) and not pcall(nefor.engine.exec, { "" }))
      finish()
    "#);
}

#[test]
fn exec_gives_the_program_its_folder_environment_and_input() {
    run(r#"
      -- More than a pipe holds, both ways.
      local input = ("stdin\0\255"):rep(30000)
      local result, err = nefor.engine.exec({ "/bin/sh", "-c", [[pwd -P; printf '%s\n' "$NEFOR_EXEC_TEST"; cat]] },
        { cwd = dir, env = { NEFOR_EXEC_TEST = "from env" }, stdin = input })
      assert(err == nil and result.stdout == dir .. "\nfrom env\n" .. input)
      assert(os.getenv("NEFOR_EXEC_TEST") == nil and nefor.engine.cwd() ~= dir)
      result, err = nefor.engine.exec { "/bin/cat" }
      assert(result.code == 0 and result.stdout == "" and err == nil, "without input it reads nothing")
      finish()
    "#);
}

#[test]
fn a_config_can_forbid_itself_to_wait_for_programs() {
    run(r#"
      local kept = { ["nefor.engine.exec"] = nefor.engine.exec, ["os.execute"] = os.execute, ["io.popen"] = io.popen }
      assert(os.execute("true") and nefor.engine.exec { "/usr/bin/true" }.code == 0)
      nefor.engine.refuse_sync_processes()
      local function refused()
        for name, start in pairs(kept) do
          local ok, err = pcall(start, name == "nefor.engine.exec" and { "/usr/bin/touch", dir .. "/ran" } or "touch " .. dir .. "/ran")
          assert(not ok and tostring(err):find(name .. ": synchronous subprocess calls are disabled", 1, true), tostring(err))
        end
        assert(not nefor.fs.exists(dir .. "/ran"))
      end
      refused()
      nefor.engine.defer(function()
        refused()
        assert(nefor.spawn { command = { "/usr/bin/true" }, on_exit = finish })
      end)
    "#);
    run(r#"
      nefor.engine.defer(function()
        local ok, err = pcall(nefor.engine.refuse_sync_processes)
        assert(not ok and tostring(err):find("during config boot", 1, true) and os.execute("true"))
        finish()
      end)
    "#);
}

/// Runs the config with a socket to connect to, and this as the other end.
fn with_socket(init: &str, peer: impl FnOnce(UnixListener) + Send + 'static) {
    let folder = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
    let path = folder.path().join("s");
    let listener = UnixListener::bind(&path).unwrap();
    let peer = std::thread::spawn(move || peer(listener));
    let init = format!("{PRELUDE}local path = nefor.runtime.argv[1]\n{init}");
    let ended = run_plain(&init, &[path.to_str().unwrap()]);
    if ended.code != 0 {
        panic!("{:?} {}", ended.executor, ended.read("failed"));
    }
    peer.join().unwrap();
}

#[test]
fn a_socket_carries_lines_both_ways_and_says_once_that_it_closed() {
    with_socket(
        r#"
          local seen = {}
          local write
          write = nefor.process.connect_unix_lines(path, function(line) seen[#seen + 1] = line end, function(why)
            assert(why == "peer closed" and table.concat(seen, "|") == "input||last\0ü", why .. table.concat(seen, "|"))
            assert(write("after it closed\n"))
            nefor.process.after(50, finish)
          end)
          for _, wrong in ipairs { "no newline", "two\nlines\n" } do
            local ok, err = write(wrong)
            assert(ok == nil and #err > 0)
          end
          local ok, err = write("é\n")
          assert(ok == true and err == nil and write("second\n"))
        "#,
        |listener| {
            let (mut socket, _) = listener.accept().unwrap();
            let mut got = [0; 10];
            socket.read_exact(&mut got).unwrap();
            assert_eq!(&got, "é\nsecond\n".as_bytes());
            socket.write_all("input\r\n\nlast\0ü\n".as_bytes()).unwrap();
        },
    );
}

#[test]
fn a_socket_that_closes_in_the_middle_of_a_write_still_gives_its_last_line() {
    with_socket(
        r#"
          local seen = {}
          local write = nefor.process.connect_unix_lines(path, function(line) seen[#seen + 1] = line end, function(why)
            assert(#seen == 1 and seen[1] == "last" and why == "peer closed", why)
            finish()
          end)
          assert(write(("x"):rep(4 * 1024 * 1024) .. "\n"))
        "#,
        |listener| {
            let (mut socket, _) = listener.accept().unwrap();
            socket.read_exact(&mut [0]).unwrap();
            socket.write_all(b"last\n").unwrap();
        },
    );
}

#[test]
fn a_socket_nobody_listens_at_is_reported_and_a_dropped_writer_still_reads() {
    with_socket(
        r#"
          local seen = {}
          nefor.process.connect_unix_lines(path .. "-none", print, function(why)
            assert(why:find("No such file", 1, true), why)
            nefor.process.connect_unix_lines(path, function(line) seen[#seen + 1] = line end, function()
              assert(#seen == 1 and seen[1] == "late")
              finish()
            end)
            collectgarbage() collectgarbage()
          end)
        "#,
        |listener| {
            let (mut socket, _) = listener.accept().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(50));
            socket.write_all(b"late\n").unwrap();
        },
    );
}
