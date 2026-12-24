//! What happens between the last look at the file and its opening, which nobody can time from
//! outside.

use std::os::unix::fs::symlink;

use super::*;

#[test]
fn a_file_that_is_replaced_at_the_last_moment_is_not_opened() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().canonicalize().unwrap().join("file");
    let other = path.with_file_name("other");
    fs::write(&other, "other").unwrap();

    let missing = Target::find(&path).unwrap();
    symlink(&other, &path).unwrap();
    assert!(missing.open(false).is_err());
    fs::remove_file(&path).unwrap();
    fs::write(&path, "new").unwrap();
    assert!(missing.open(false).is_err());

    let found = Target::find(&path).unwrap();
    let moved = path.with_file_name("moved");
    fs::rename(&path, &moved).unwrap();
    for to_read in [false, true] {
        for target in [&other, &moved] {
            symlink(target, &path).unwrap();
            assert!(found.open(to_read).is_err());
            fs::remove_file(&path).unwrap();
        }
        fs::write(&path, "another").unwrap();
        assert!(found.open(to_read).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"another");
        fs::remove_file(&path).unwrap();
    }
    assert_eq!(fs::read(&other).unwrap(), b"other");
}

/// The path has been resolved, so a link in it was made just now.
#[test]
fn a_folder_that_has_become_a_link_is_not_entered() {
    let scratch = tempfile::tempdir().unwrap();
    let scratch = scratch.path().canonicalize().unwrap();
    fs::create_dir_all(scratch.join("folder/inner")).unwrap();
    symlink("folder", scratch.join("link")).unwrap();
    assert!(open_parent(&scratch.join("folder/inner/file")).is_ok());
    assert!(open_parent(&scratch.join("link/file")).is_err());
    assert!(open_parent(&scratch.join("link/inner/file")).is_err());
}
