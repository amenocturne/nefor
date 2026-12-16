fn spawn_tool_invoke(
    out_tx: &mpsc::Sender<Line>,
    body: &Map<String, Value>,
    cancels: &Cancels,
) -> tokio::task::JoinHandle<io::Result<()>> {
    tokio::spawn(tool_invocation(out_tx, body, cancels))
}
