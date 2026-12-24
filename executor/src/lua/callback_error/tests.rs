use super::*;

#[test]
fn a_long_message_is_clipped_between_characters() {
    let start = "x".repeat(MESSAGE_BYTES - 1);
    assert_eq!(bounded(format!("{start}é")), format!("{start}{CLIPPED}"));
    assert_eq!(bounded("short é".into()), "short é");
}
