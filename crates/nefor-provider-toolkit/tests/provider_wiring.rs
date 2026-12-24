#[test]
fn every_provider_client_is_built_through_shared_trust() {
    let sources = [
        include_str!("../../../plugins/openai/src/service.rs"),
        include_str!("../../../plugins/chatgpt/src/main.rs"),
        include_str!("../../../plugins/chatgpt/src/oauth.rs"),
        include_str!("../../../plugins/chatgpt/src/service.rs"),
    ]
    .concat();
    assert!(!sources.contains("Client::new()") && !sources.contains("Client::builder()"));
    let shared = sources.matches("nefor_provider_toolkit::http::client()");
    assert_eq!(shared.count(), 3);
}
