use super::*;

#[tokio::test]
async fn writer_closure_reclaims_script_task_without_inbound_traffic() {
    let (out_tx, mut out_rx) = mpsc::channel(4);
    let host = LuaHost::new("mock-plugin", out_tx.clone()).unwrap();
    host.exec_script(
        "closed",
        r#"
        nefor.on("peer.completion.request", function()
            nefor.emit("accepted")
            nefor.sleep(60000)
            nefor.emit("false-success")
        end)
    "#,
    )
    .await
    .unwrap();
    host.on_ready().await.unwrap();
    let (in_tx, mut in_rx) = mpsc::channel(4);
    let body = serde_json::json!({"kind":"peer.completion.request"})
        .as_object()
        .unwrap()
        .clone();
    in_tx
        .send(Ok(wire::Incoming {
            from: "peer".into(),
            body,
        }))
        .await
        .unwrap();
    let (_open, mut input_ended) = oneshot::channel();
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        tokio::join!(
            run_dispatch_loop(&host, &mut in_rx, &out_tx, &mut input_ended),
            async {
                out_rx.recv().await.unwrap();
                drop(out_rx);
            }
        )
        .0
    })
    .await
    .unwrap();
    assert!(matches!(result, Err(MockError::WriterClosed(_))));
    // The loop returns only after aborting and joining its owned scripts.
    drop(in_tx);
}
