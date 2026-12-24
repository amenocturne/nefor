use super::*;

#[test]
fn preserves_destinations_without_interpretation() {
    for raw in [
        "HTTPS://Example.COM",
        "docs/a.md",
        "#section",
        "custom:thing",
        "file:///a",
        "",
    ] {
        assert_eq!(LinkTarget::new(raw).as_str(), raw);
    }
}
