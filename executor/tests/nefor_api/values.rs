//! `nefor.json`, `nefor.log`, and what a config can ask about itself.

use super::{run, run_plain};

#[test]
fn json_keeps_values_and_tells_an_empty_array_from_an_empty_object() {
    run(r##"
      local json = nefor.json
      assert(json.encode { 1, 2, 3 } == "[1,2,3]" and json.encode({}) == "{}")
      assert(json.encode(json.mark_array {}) == "[]")
      local value = json.decode(json.encode { a = 1, b = "x\0ü", c = { 1, { d = 2.5 } } })
      assert(value.a == 1 and math.type(value.a) == "integer" and value.b == "x\0ü" and value.c[2].d == 2.5)
      local array, object = json.decode("[]"), json.decode("{}")
      assert(json.is_array(array) and not json.is_array(object) and not json.is_array("[]"))
      assert(json.encode { array, object } == "[[],{}]" and next(array) == nil and next(object) == nil)
      finish()
    "##);
}

#[test]
fn what_is_no_json_is_an_error_beside_nil_and_null_is_a_value() {
    run(r##"
      local json = nefor.json
      for _, text in ipairs { "{not valid", "", '"\255"' } do
        local value, err = json.decode(text)
        assert(value == nil and type(err) == "string")
      end
      for _, value in ipairs { print, { "\255" } } do
        local text, err = json.encode(value)
        assert(text == nil and type(err) == "string")
      end
      assert(json.decode("null") ~= nil and json.decode("false") == false)
      assert(select("#", json.encode({})) == 1 and select("#", json.decode("[]")) == 1)
      finish()
    "##);
}

#[test]
fn a_config_knows_its_arguments_folders_versions_and_neighbours() {
    let argv = ["", "--literal=空 白", "line\nnext"];
    let ended = run_plain(
        r#"
          local argv = nefor.runtime.argv
          assert(#argv == 3 and argv[1] == "" and argv[2] == "--literal=空 白" and argv[3] == "line\nnext")
          local real = nefor.engine.exec({ "/bin/pwd", "-P" }, { cwd = NEFOR_CONFIG_DIR }).stdout
          assert(real == NEFOR_CONFIG_DIR .. "\n")
          assert(nefor.fs.data_root():match("/data$"))
          assert(nefor.engine.cwd() == nefor.engine.exec { "/bin/pwd", "-P" }.stdout:sub(1, -2))
          assert(nefor.engine.version():find(nefor.engine.release_version, 1, true) and type(nefor.version) == "string")
          assert(nefor.fs.mkdir_p(NEFOR_CONFIG_DIR .. "/people").ok)
          for file, text in pairs { ["people/guest.lua"] = "return ...", ["people/init.lua"] = "return 'all'" } do
            local handle <close> = assert(io.open(NEFOR_CONFIG_DIR .. "/" .. file, "w"))
            handle:write(text)
          end
          assert(require("people.guest") == "people.guest" and require("people") == "all")
          nefor.engine.exit(5)
        "#,
        &argv,
    );
    ended.executor.unwrap();
    assert_eq!(ended.code, 5);
}

#[test]
fn log_takes_a_message_and_a_table_of_fields() {
    run(r#"
      local log = nefor.log
      for _, level in ipairs { "debug", "info", "warn", "error" } do
        log[level]("message")
        log[level]("message", { text = "x\255", count = 3, nested = {} })
        log[level](42)
        for want, call in pairs { ["missing message"] = {}, ["must be a table or nil"] = { "message", 123 } } do
          local ok, err = pcall(log[level], table.unpack(call))
          assert(not ok and tostring(err):find(want, 1, true))
        end
      end
      finish()
    "#);
}
