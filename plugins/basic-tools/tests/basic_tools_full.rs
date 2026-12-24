mod support;

use serde_json::json;
use std::time::{Duration, Instant};
use support::{shell, Plugin};
use tokio::time::timeout;

#[tokio::test]
async fn incomplete_characters_at_the_end_show_in_the_stream_and_in_the_result() {
    let mut plugin = Plugin::start().await;
    let script = "printf '\\320\\226\\342\\202'; printf '\\360\\237\\230\\200\\320' >&2";
    plugin.send(shell("suffix", script)).await;
    let (live, result) = plugin.streams_and_result().await;
    assert_eq!((&*live.stdout, &*live.stderr), ("Ж\u{fffd}", "😀\u{fffd}"));
    assert_eq!(result["output"]["stdout"], live.stdout);
    assert_eq!(result["output"]["stderr"], live.stderr);
}

#[tokio::test]
async fn a_quick_command_does_not_wait_for_a_slow_one() {
    let mut plugin = Plugin::start().await;
    plugin.send(shell("slow", "sleep 0.5; echo slow")).await;
    plugin.send(shell("fast", "echo fast")).await;
    for id in ["fast", "slow"] {
        let (_, result) = plugin.streams_and_result().await;
        assert_eq!(result["id"], id);
        assert_eq!(result["output"]["stdout"], format!("{id}\n"));
    }
}

// Several runs, because each one kills the group at an arbitrary point of
// its members' forks. A child that escapes holds the output pipes.
#[tokio::test]
async fn cancellation_kills_children_that_are_being_forked() {
    let mut plugin = Plugin::start().await;
    for _ in 0..5 {
        let script = "f() { i=0; while [ $i -lt 100 ]; do sleep 30 & i=$((i+1)); done; wait; }
            f & f & f & echo $$; wait";
        plugin.send(shell("forking", script)).await;
        let started = plugin.next().await;
        let group: i32 = started["text"].as_str().unwrap().trim().parse().unwrap();
        plugin
            .send(json!({"id": "forking", "operation": "capability.cancel"}))
            .await;
        let (_, result) = plugin.streams_and_result().await;
        let error = result["error"].as_str().unwrap();
        assert!(error.contains("cancelled"), "{error}");
        // Killed children stay zombies until init reaps them.
        timeout(Duration::from_secs(20), async {
            while unsafe { libc::killpg(group, 0) } == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("a child escaped the kill");
    }
}

// Logcat-scale output must arrive as a paced preview, not one line per
// pipe read, and with a bounded result.
#[tokio::test]
async fn a_flood_of_output_is_paced_shortened_and_followed_by_later_work() {
    const FLUSH_INTERVAL_MS: u128 = 200;
    let mut plugin = Plugin::start().await;
    let started = Instant::now();
    let script = "head -c 536870912 /dev/zero | tr '\\0' a | tee /dev/stderr; printf END";
    plugin.send(shell("flood", script)).await;
    let (live, result) = plugin.streams_and_result().await;
    let elapsed = started.elapsed().as_millis();
    assert!(
        live.lines <= 2 * (elapsed / FLUSH_INTERVAL_MS + 2),
        "{} stream lines in {elapsed} ms exceeds two per interval",
        live.lines
    );
    assert!(live.stdout.len() < 536870912);
    assert!(live.stdout.ends_with("aaaEND"));
    let stdout = result["output"]["stdout"].as_str().unwrap();
    assert!(stdout.ends_with("aaaEND"));
    assert!(stdout.contains(" bytes of output omitted ...]"));
    assert!(stdout.len() < 1024 * 1024 + 100);
    assert_eq!(result["output"]["termination"]["code"], 0);

    plugin.send(shell("later", "printf ok")).await;
    let (_, later) = plugin.streams_and_result().await;
    assert_eq!(later["id"], "later");
    assert_eq!(later["output"]["stdout"], "ok");
    assert!(plugin.finish().await.success());
}
