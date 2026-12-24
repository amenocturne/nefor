use super::*;
use serde_json::json;
use tempfile::tempdir;

#[tokio::test]
async fn writes_text_and_reports_byte_count() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("out.txt");
    let path_str = path.to_str().unwrap();
    let out = run(&json!({"path": path_str, "new_string": "hello"}))
        .await
        .unwrap();
    assert!(out.starts_with("wrote 5 bytes to"));
    let read_back = std::fs::read_to_string(&path).unwrap();
    assert_eq!(read_back, "hello");
}

#[tokio::test]
async fn empty_content_truncates_to_zero() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("empty.txt");
    std::fs::write(&path, "preexisting").unwrap();
    let path_str = path.to_str().unwrap();
    run(&json!({"path": path_str, "new_string": ""}))
        .await
        .unwrap();
    let read_back = std::fs::read_to_string(&path).unwrap();
    assert!(read_back.is_empty());
}

#[tokio::test]
async fn creates_missing_parent_directories() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("a/b/c/file.txt");
    let path_str = path.to_str().unwrap();
    run(&json!({"path": path_str, "new_string": "hi"}))
        .await
        .unwrap();
    let read_back = std::fs::read_to_string(&path).unwrap();
    assert_eq!(read_back, "hi");
}

#[tokio::test]
async fn rejects_existing_directory_path() {
    let dir = tempdir().unwrap();
    let path_str = dir.path().to_str().unwrap();
    let err = run(&json!({"path": path_str, "new_string": "x"}))
        .await
        .unwrap_err();
    assert!(matches!(err, ToolError::IsDirectory { .. }));
}

#[tokio::test]
async fn rejects_arguments_without_a_path_or_a_text() {
    for args in [
        json!({"new_string": "x"}),
        json!({"path": "", "new_string": "x"}),
        json!({"path": "/tmp/out"}),
    ] {
        let err = run(&args).await.unwrap_err();
        assert!(matches!(err, ToolError::BadArgs { .. }), "got {err:?}");
    }
}

#[tokio::test]
async fn replaces_one_exact_match() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("file.txt");
    std::fs::write(&path, "alpha\nbeta\ngamma\n").unwrap();
    let out = run(&json!({
        "path": path.to_str().unwrap(),
        "old_string": "beta",
        "new_string": "BETA"
    }))
    .await
    .unwrap();
    assert!(out.contains("edited"));
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "alpha\nBETA\ngamma\n"
    );
}

#[tokio::test]
async fn exact_edit_allows_empty_replacement() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("file.txt");
    std::fs::write(&path, "keep remove keep").unwrap();
    run(&json!({
        "path": path.to_str().unwrap(),
        "old_string": " remove",
        "new_string": ""
    }))
    .await
    .unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "keep keep");
}

#[tokio::test]
async fn exact_edit_rejects_missing_or_ambiguous_match() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("file.txt");
    std::fs::write(&path, "x x").unwrap();
    for old_string in ["missing", "x"] {
        let err = run(&json!({
            "path": path.to_str().unwrap(),
            "old_string": old_string,
            "new_string": "y"
        }))
        .await
        .unwrap_err();
        assert!(matches!(err, ToolError::BadArgs { .. }));
    }
}
