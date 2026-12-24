mod support;

use std::time::Duration;
use support::{shell, Plugin};
use tokio::process::Command;

#[tokio::test]
async fn plugin_stdin_eof_reaps_shell_and_kills_its_child_without_sweeping_reaped_jobs() {
    struct KillGroupOnFailure(i32);
    impl Drop for KillGroupOnFailure {
        fn drop(&mut self) {
            // Process groups reported by the two fixture shells only.
            unsafe { libc::killpg(self.0, libc::SIGKILL) };
        }
    }

    async fn job(plugin: &mut Plugin, id: &str, script: &str) -> (KillGroupOnFailure, i32) {
        plugin.send(shell(id, script)).await;
        let line = plugin.next().await;
        let pids: Vec<i32> = line["text"]
            .as_str()
            .unwrap()
            .split_whitespace()
            .map(|pid| pid.parse().unwrap())
            .collect();
        let [leader, child] = pids[..] else {
            panic!("{line}")
        };
        assert_eq!(unsafe { libc::getpgid(child) }, leader);
        (KillGroupOnFailure(leader), child)
    }

    tokio::time::timeout(Duration::from_secs(20), async {
        let mut plugin = Plugin::start().await;
        let (background, background_child) = job(
            &mut plugin,
            "background",
            "sleep 30 </dev/null >/dev/null 2>&1 & echo $$ $!",
        )
        .await;
        assert_eq!(plugin.streams_and_result().await.1["id"], "background");
        let (active, child) = job(&mut plugin, "active", "sleep 30 & echo $$ $!; wait").await;

        assert!(plugin.finish().await.success());
        assert_eq!(
            unsafe { libc::kill(active.0, 0) },
            -1,
            "leader must be reaped"
        );
        assert_eq!(unsafe { libc::getpgid(background_child) }, background.0);
        loop {
            let status = Command::new("/bin/ps")
                .args(["-o", "stat=", "-p", &child.to_string()])
                .output()
                .await
                .unwrap();
            if !status.status.success() || status.stdout.trim_ascii_start().starts_with(b"Z") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("EOF must exit the plugin and terminate the active group");
}

// A command that holds a pipe of another one keeps that command's call waiting.
#[tokio::test]
async fn commands_started_at_once_do_not_inherit_each_others_pipes() {
    let mut plugin = Plugin::start().await;
    let mut open_files = Vec::new();
    for commands in [1, 30, 30, 30, 30, 30] {
        for id in 0..commands {
            plugin.send(shell(&id.to_string(), "echo /dev/fd/*")).await;
        }
        for _ in 0..commands {
            let (_, answer) = plugin.streams_and_result().await;
            open_files.push(answer["output"]["stdout"].as_str().unwrap().to_owned());
        }
    }
    let alone = open_files.remove(0);
    let inherited: Vec<_> = open_files.iter().filter(|files| **files != alone).collect();
    assert!(inherited.is_empty(), "alone: {alone}at once: {inherited:?}");
}
