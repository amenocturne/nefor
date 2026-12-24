use super::*;

#[test]
fn a_time_always_has_milliseconds() {
    let at = time::macros::datetime!(2026-04-01 02:03:04.789999 UTC);
    assert_eq!(iso8601(at), "2026-04-01T02:03:04.789Z");
    let at = time::macros::datetime!(2026-04-01 02:03:04 UTC);
    assert_eq!(iso8601(at), "2026-04-01T02:03:04.000Z");
}
