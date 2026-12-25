//! `nefor.fs`.

use super::run;

#[test]
fn a_verified_append_opens_only_a_file_with_exactly_these_bytes() {
    let ended = run(r#"
      local open, path = nefor.fs.open_verified_append, dir .. "/file"
      assert(not open(path, {}) and not nefor.fs.exists(path), "it does not make the file")
      local file <close> = assert(io.open(path, "w"))
      file:write("alpha\nbeta\n")
      file:close()
      for _, wrong in ipairs { { "alpha\n" }, { "alpha\n", "xxxx\n" }, { "alpha\n", "beta\n", "more" } } do
        local handle, err = open(path, wrong)
        assert(handle == nil and type(err) == "string")
      end
      assert(not open(dir, {}))
      local handle = assert(open(path, { "alpha\n", "beta\n" }))
      assert(handle:write("again\n") and handle:flush() and handle:close())
      local ok, err = handle:write("too late")
      assert(ok == nil and err == "file is closed")
      finish()
    "#);
    assert_eq!(ended.read("file"), "alpha\nbeta\nagain\n");
}

#[test]
fn an_open_file_notices_that_its_path_names_another_one() {
    let ended = run(r#"
      local path = dir .. "/journal"
      local journal = assert(nefor.fs.open_append(path))
      assert(journal:check_path(path) and journal:write("row\n") and journal:sync(path))
      assert(os.rename(path, dir .. "/old") and nefor.fs.create_file(path, "row\n"))
      for _, check in ipairs { "check_path", "sync" } do
        local ok, err = journal[check](journal, path)
        assert(ok == nil and err == "append path no longer names the open file", err)
      end
      assert(journal:close() == true)
      local closed, reason = journal:close()
      assert(closed == nil and reason == "file is closed")
      assert(not journal:sync(path))
      finish()
    "#);
    assert_eq!(ended.read("journal"), "row\n");
    assert_eq!(ended.read("old"), "row\n");
}

#[test]
fn files_are_read_as_bytes_and_a_failure_is_returned() {
    run(r#"
      for _, bytes in ipairs { "\0\255\r\n", "" } do
        local path = dir .. "/bytes" .. #bytes
        assert(nefor.fs.create_file(path, bytes))
        local got, err = nefor.fs.read(path)
        assert(got == bytes and err == nil)
        local again, reason = nefor.fs.create_file(path, "other")
        assert(again == nil and type(reason) == "string" and nefor.fs.read(path) == bytes)
        assert(nefor.fs.write_file(path, bytes .. "new") and nefor.fs.read(path) == bytes .. "new")
      end
      for _, path in ipairs { dir .. "/missing", dir } do
        local got, err = nefor.fs.read(path)
        assert(got == nil and type(err) == "string")
      end
      local written, reason = nefor.fs.write_file(dir, "a folder")
      assert(written == nil and type(reason) == "string")
      for _, value in ipairs { false, 42, {} } do assert(not pcall(nefor.fs.read, value)) end
      finish()
    "#);
}

#[test]
fn folders_are_made_listed_and_removed() {
    run(r#"
      local fs = nefor.fs
      assert(fs.mkdir_p(dir .. "/a/b") and fs.mkdir_p(dir .. "/a/b"))
      assert(fs.create_file(dir .. "/a/.hidden", "x") and fs.mkdir_p(dir .. "/a/.hidden/c") == nil)
      assert(os.execute("ln -s b " .. dir .. "/a/link && ln -s nowhere " .. dir .. "/a/dangling"))
      local function sorted(entries, field)
        for i, entry in ipairs(entries) do entries[i] = entry.name .. "=" .. tostring(entry[field]) end
        table.sort(entries)
        return table.concat(entries, " ")
      end
      local entries = assert(fs.list_dir(dir .. "/a"))
      for _, entry in ipairs(entries) do
        assert(entry.name == "dangling" or math.abs(os.time() - entry.modified_at) < 60)
      end
      assert(sorted(entries, "is_dir") == ".hidden=false b=true dangling=false link=true")
      assert(sorted(assert(fs.list_dir_physical(dir .. "/a/")), "kind") == ".hidden=file b=directory dangling=other link=other")
      assert(#fs.list_dir(dir .. "/a/link") == 0)
      for _, path in ipairs { "/a/link", "/a/link/", "/a/.hidden", "/missing" } do
        local got, err = fs.list_dir_physical(dir .. path)
        assert(got == nil and type(err) == "string", path)
      end
      local got, err = fs.list_dir(dir .. "/missing")
      assert(got == nil and err:find("missing", 1, true))
      assert(fs.remove_dir_all(dir .. "/a") and not fs.exists(dir .. "/a"))
      assert(fs.remove_dir_all(dir .. "/a") == nil)
      finish()
    "#);
}

#[test]
fn a_path_can_be_asked_what_it_is() {
    run(r#"
      local fs = nefor.fs
      assert(fs.create_file(dir .. "/file", "x") and fs.mkdir_p(dir .. "/folder"))
      assert(os.execute("cd " .. dir .. " && ln -s file to-file && ln -s folder to-folder && ln -s none to-none"
        .. " && cp file script && chmod +x script"))
      local names = { "exists", "is_file", "is_regular_file", "is_dir", "is_symlink", "is_executable" }
      for path, want in pairs {
        file = "yyy---", folder = "y--y--", script = "yyy--y", missing = "------",
        ["to-file"] = "yy--y-", ["to-folder"] = "y--yy-", ["to-none"] = "----y-",
      } do
        local got = ""
        for _, name in ipairs(names) do got = got .. (fs[name](dir .. "/" .. path) and "y" or "-") end
        assert(got == want, path .. " " .. got)
      end
      finish()
    "#);
}

#[test]
fn a_real_folder_is_found_through_links_before_dots() {
    run(r#"
      local fs = nefor.fs
      assert(fs.mkdir_p(dir .. "/real/child") and fs.create_file(dir .. "/real/file", ""))
      assert(os.execute("ln -s real/child " .. dir .. "/alias"))
      local path, err = fs.canonical_dir(dir .. "/alias/..")
      assert(path == dir .. "/real" and err == nil, path)
      for _, wrong in ipairs { "/real/file", "/real/missing" } do
        path, err = fs.canonical_dir(dir .. wrong)
        assert(path == nil and type(err) == "string")
      end
      finish()
    "#);
}

#[test]
fn a_temporary_folder_is_new_each_time_and_in_the_folder_asked_for() {
    run(r#"
      local fs, parent = nefor.fs, dir .. "/with space"
      assert(fs.mkdir_p(parent))
      local first, second = assert(fs.temp_dir(parent)), assert(fs.temp_dir(parent))
      assert(first ~= second and #fs.list_dir(first) == 0 and #fs.list_dir(parent) == 2)
      local path, err = fs.temp_dir(parent .. "/missing")
      assert(path == nil and err:find("missing", 1, true) and not fs.exists(parent .. "/missing"))
      finish()
    "#);
}
