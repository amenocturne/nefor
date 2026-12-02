#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    #[derive(Debug)]
    struct Plan(PreparedWrite, Value);

    impl Plan {
        fn resolved_path(&self) -> &Path {
            self.0.resolved_path()
        }
        fn execute(self) -> Result<String, ToolError> {
            self.0.execute_edited(&self.1)
        }
    }

    struct Fixture {
        _scratch: TempDir,
        cwd: PathBuf,
        outside: PathBuf,
        home: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let scratch = tempfile::tempdir().unwrap();
            let root = scratch.path().canonicalize().unwrap();
            let cwd = root.join("work");
            let outside = root.join("work-other");
            let home = root.join("injected-home");
            for dir in [&cwd, &outside, &home] {
                fs::create_dir(dir).unwrap();
            }
            Self {
                _scratch: scratch,
                cwd,
                outside,
                home,
            }
        }

        fn replace(&self, path: impl AsRef<Path>) -> Result<Plan, ToolError> {
            self.plan(json!({"path": path.as_ref(), "new_string": "now"}))
        }

        fn edit(&self, path: &str, old: &str, new: &str) -> Result<Plan, ToolError> {
            self.plan(json!({"path": path, "old_string": old, "new_string": new}))
        }

        fn plan(&self, args: Value) -> Result<Plan, ToolError> {
            let target = WriteTargetRequest::new(&args, &self.cwd, &self.home)?.resolve()?;
            Ok(Plan(target, args))
        }
    }

    #[test]
    fn oversized_existing_edit_is_refused_without_truncating() {
        let f = Fixture::new();
        let leaf = f.cwd.join("leaf");
        let before = format!("needle{}end", "x".repeat(EDIT_INPUT_CAP));
        fs::write(&leaf, &before).unwrap();
        assert!(matches!(
            f.edit("leaf", "needle", "ok").unwrap().execute(),
            Err(ToolError::TooLarge { .. })
        ));
        assert_eq!(fs::read_to_string(&leaf).unwrap(), before);
        fs::write(&leaf, &before[..EDIT_INPUT_CAP]).unwrap();
        assert!(f.edit("leaf", "needle", "ok").unwrap().execute().is_ok());
    }

    #[test]
    fn edit_checks_actual_stream_and_bounds_replacement() {
        let mut endless = io::repeat(b'x');
        let mut bytes_read = 0;
        let mut count = |buf: &mut [u8]| {
            let count = endless.read(buf)?;
            bytes_read += count;
            Ok(count)
        };
        struct Reader<F>(F);
        impl<F: FnMut(&mut [u8]) -> io::Result<usize>> Read for Reader<F> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                (self.0)(buf)
            }
        }
        assert!(matches!(
            read_edit_input(Reader(&mut count), "growing"),
            Err(ToolError::TooLarge { .. })
        ));
        assert_eq!(bytes_read, EDIT_INPUT_CAP + 1);
        assert!(replacement("old!", 0, 3, &"x".repeat(EDIT_OUTPUT_CAP)).is_err());
    }

    #[test]
    fn preparation_keeps_destination_and_edit_class_but_not_either_body() {
        let f = Fixture::new();
        fs::write(f.cwd.join("leaf"), "prefix actual suffix").unwrap();
        let args = json!({"path":"leaf", "old_string":"original-old-sentinel", "new_string":"original-new-sentinel"});
        let request = WriteTargetRequest::new(&args, &f.cwd, &f.home).unwrap();
        drop(args);
        assert!(!format!("{request:?}").contains("sentinel"));
        let target = request.resolve().unwrap();
        assert!(!format!("{target:?}").contains("sentinel"));
        target
            .execute_edited(&json!({"path":"leaf", "old_string":"actual", "new_string":"edited"}))
            .unwrap();
        assert_eq!(
            fs::read_to_string(f.cwd.join("leaf")).unwrap(),
            "prefix edited suffix"
        );
    }

    #[test]
    fn bare_tilde_refuses_the_injected_home_directory() {
        let f = Fixture::new();
        let ToolError::Io { path, message } = f.replace("~").unwrap_err() else {
            panic!("expected a regular-file refusal");
        };
        assert_eq!(path, "~");
        assert_eq!(message, "prepared writes require a regular file");
        assert!(!f.cwd.join("~").exists());
        assert!(f.home.is_dir());
    }

    #[test]
    fn other_user_tilde_spelling_remains_literal() {
        let f = Fixture::new();
        let plan = f.replace("~other").unwrap();
        let leaf = f.cwd.join("~other");
        assert_eq!(plan.resolved_path(), leaf);
        plan.execute().unwrap();
        assert_eq!(fs::read(leaf).unwrap(), b"now");
    }

    #[test]
    fn creates_only_the_missing_leaf_from_injected_home() {
        let f = Fixture::new();
        let plan = f.replace("~/new").unwrap();
        let leaf = f.home.join("new");
        assert_eq!(plan.resolved_path(), leaf);
        assert!(!leaf.exists());
        assert_eq!(plan.execute().unwrap(), "wrote 3 bytes to ~/new");
        assert_eq!(fs::read(&leaf).unwrap(), b"now");
        assert!(!f.cwd.join("new").exists());
    }

    #[test]
    fn existing_leaf_overwrite_and_unique_edit_use_the_canonical_target() {
        let f = Fixture::new();
        let leaf = f.cwd.join("leaf");
        fs::write(&leaf, "long original contents").unwrap();
        symlink("leaf", f.cwd.join("alias")).unwrap();
        let plan = f.replace("alias").unwrap();
        assert_eq!(plan.resolved_path(), leaf);
        assert_eq!(fs::read(&leaf).unwrap(), b"long original contents");
        plan.execute().unwrap();
        assert_eq!(fs::read(&leaf).unwrap(), b"now");
        assert!(f.cwd.join("alias").is_symlink());
        let id = Identity::of(&fs::metadata(&leaf).unwrap());
        let plan = f.edit("alias", "o", "").unwrap();
        assert_eq!(
            plan.execute().unwrap(),
            "edited alias; changed 1 line(s), byte delta -1"
        );
        assert_eq!(fs::read(&leaf).unwrap(), b"nw");
        assert_eq!(Identity::of(&fs::metadata(&leaf).unwrap()), id);
    }

    #[test]
    fn exact_edit_failure_leaves_bytes_and_missing_edit_does_not_create() {
        let f = Fixture::new();
        let leaf = f.cwd.join("leaf");
        for (contents, old) in [
            (&b"no match"[..], "x"),
            (b"xx", "x"),
            (b"x\0", "x"),
            (b"x\xff", "x"),
        ] {
            fs::write(&leaf, contents).unwrap();
            assert!(f.edit("leaf", old, "y").unwrap().execute().is_err());
            assert_eq!(fs::read(&leaf).unwrap(), contents);
        }
        assert!(f.edit("absent", "x", "y").is_err());
        assert!(!f.cwd.join("absent").exists());
    }

    #[test]
    fn os_resolves_symlink_before_dotdot_and_caller_can_approve_outside() {
        let f = Fixture::new();
        fs::create_dir(f.outside.join("nested")).unwrap();
        symlink(f.outside.join("nested"), f.cwd.join("alias")).unwrap();
        fs::write(f.cwd.join("leaf"), "not the resolved leaf").unwrap();
        let outside_leaf = f.outside.join("leaf");
        assert!(outside_leaf
            .to_str()
            .unwrap()
            .starts_with(f.cwd.to_str().unwrap()));
        for existing in [false, true] {
            let plan = f.replace("alias/../leaf").unwrap();
            assert_eq!(plan.resolved_path(), outside_leaf);
            assert!(!plan.resolved_path().starts_with(&f.cwd));
            assert!(plan.resolved_path().starts_with(&f.outside));
            assert_eq!(outside_leaf.exists(), existing);
            // Model a caller that permits the outside verdict (e.g. yolo).
            plan.execute().unwrap();
            assert_eq!(fs::read(&outside_leaf).unwrap(), b"now");
        }
        assert_eq!(
            fs::read(f.cwd.join("leaf")).unwrap(),
            b"not the resolved leaf"
        );
    }

    #[test]
    fn does_not_guess_a_missing_leaf_from_other_failures() {
        let f = Fixture::new();
        symlink("absent", f.cwd.join("dangling")).unwrap();
        symlink("loop", f.cwd.join("loop")).unwrap();
        fs::write(f.cwd.join("file"), "ordinary").unwrap();
        let socket = std::os::unix::net::UnixListener::bind(f.cwd.join("socket")).unwrap();
        for raw in [
            "absent/leaf",
            "dangling",
            "dangling/leaf",
            "loop/leaf",
            "file/leaf",
            "absent/",
            "absent/.",
            ".",
            "socket",
            "nul\0name",
        ] {
            assert!(f.replace(raw).is_err(), "accepted {raw:?}");
        }
        drop(socket);
        assert!(!f.cwd.join("absent").exists());
    }

    #[test]
    fn refuses_if_requested_directory_or_leaf_alias_retargets() {
        let f = Fixture::new();
        let local = f.cwd.join("leaf");
        let other = f.outside.join("leaf");
        fs::write(&local, "original").unwrap();
        fs::write(&other, "outside").unwrap();
        for (requested, initial, changed) in [
            ("alias/leaf", f.cwd.clone(), f.outside.clone()),
            ("alias", local.clone(), other.clone()),
        ] {
            let alias = f.cwd.join("alias");
            symlink(initial, &alias).unwrap();
            let plan = f.replace(requested).unwrap();
            assert_eq!(plan.resolved_path(), local);
            fs::remove_file(&alias).unwrap();
            symlink(changed, &alias).unwrap();
            assert!(plan.execute().is_err());
            assert_eq!(fs::read(&local).unwrap(), b"original");
            assert_eq!(fs::read(&other).unwrap(), b"outside");
            fs::remove_file(alias).unwrap();
        }
    }

    #[test]
    fn refuses_if_approved_ancestor_becomes_an_alias() {
        let f = Fixture::new();
        let parent = f.cwd.join("parent");
        fs::create_dir(&parent).unwrap();
        fs::write(parent.join("existing"), "original").unwrap();
        fs::write(f.outside.join("existing"), "outside").unwrap();
        let edit = f.edit("parent/existing", "original", "changed").unwrap();
        let create = f.replace("parent/new").unwrap();
        let renamed = f.cwd.join("renamed");
        fs::rename(&parent, &renamed).unwrap();
        symlink(&f.outside, &parent).unwrap();
        assert!(edit.execute().is_err());
        assert!(create.execute().is_err());
        assert_eq!(fs::read(renamed.join("existing")).unwrap(), b"original");
        assert_eq!(fs::read(f.outside.join("existing")).unwrap(), b"outside");
        assert!(!f.outside.join("new").exists());
    }

    #[test]
    fn refuses_replaced_regular_parent_even_when_leaf_still_missing() {
        let f = Fixture::new();
        let parent = f.cwd.join("parent");
        fs::create_dir(&parent).unwrap();
        let plan = f.replace("parent/new").unwrap();
        let renamed = f.cwd.join("renamed");
        fs::rename(&parent, &renamed).unwrap();
        fs::create_dir(&parent).unwrap();
        assert!(plan.execute().is_err());
        assert!(!parent.join("new").exists());
        assert!(!renamed.join("new").exists());
    }

    #[test]
    fn refuses_replaced_leaf_and_never_adopts_an_unplanned_file() {
        let f = Fixture::new();
        let existing = f.cwd.join("existing");
        let outside = f.outside.join("leaf");
        fs::write(&existing, "original").unwrap();
        fs::write(&outside, "outside").unwrap();
        let plan = f.replace(&existing).unwrap();
        fs::remove_file(&existing).unwrap();
        fs::write(&existing, "replacement").unwrap();
        assert!(plan.execute().is_err());
        assert_eq!(fs::read(&existing).unwrap(), b"replacement");
        let plan = f.replace(&existing).unwrap();
        fs::remove_file(&existing).unwrap();
        symlink(&outside, &existing).unwrap();
        assert!(plan.execute().is_err());
        assert_eq!(fs::read(&outside).unwrap(), b"outside");
        let plan = f.replace("new").unwrap();
        fs::write(f.cwd.join("new"), "unexpected").unwrap();
        assert!(plan.execute().is_err());
        assert_eq!(fs::read(f.cwd.join("new")).unwrap(), b"unexpected");
    }
    #[test]
    fn final_open_rechecks_the_leaf_without_truncating() {
        let f = Fixture::new();
        let leaf = f.cwd.join("leaf");
        let op = Operation::Replace;
        let missing = Target::inspect(&leaf).unwrap();
        fs::write(&leaf, "appeared").unwrap();
        assert_eq!(
            missing.open_leaf(&op).unwrap_err().raw_os_error(),
            Some(libc::EEXIST)
        );
        assert_eq!(fs::read(&leaf).unwrap(), b"appeared");

        let existing = Target::inspect(&leaf).unwrap();
        fs::remove_file(&leaf).unwrap();
        fs::write(&leaf, "different inode").unwrap();
        assert!(existing.open_leaf(&op).is_err());
        assert_eq!(fs::read(&leaf).unwrap(), b"different inode");

        fs::remove_file(&leaf).unwrap();
        symlink(f.outside.join("leaf"), &leaf).unwrap();
        fs::write(f.outside.join("leaf"), "not the approved leaf").unwrap();
        assert!(existing.open_leaf(&op).is_err());
        assert_eq!(
            fs::read(f.outside.join("leaf")).unwrap(),
            b"not the approved leaf"
        );
    }
}
