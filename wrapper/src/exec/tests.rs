use std::process::Stdio;
use std::time::Duration;

use tokio::process;
use tokio::sync::mpsc;

use super::*;

fn options(directory: &tempfile::TempDir) -> ExecOptions {
    ExecOptions {
        json: false,
        screen: false,
        output_last_message: None,
        // Stdin is that of the tests.
        control_socket: Some(directory.path().join("control")),
        one_shot: false,
        prompt: None,
    }
}

/// A shell script in the place of an engine. Its first argument is the path of the channel.
fn engine(script: &str) -> Engine {
    let mut command = process::Command::new("/bin/sh");
    command.args(["-c", script]).stdout(Stdio::piped());
    Engine::start(command, &[]).unwrap()
}

/// The config's end of the channel, or the caller's end of the control socket.
struct Peer(Lines<BufReader<UnixStream>>);

impl Peer {
    async fn connect(engine: &Engine) -> Self {
        let address = engine.channel.local_addr().unwrap();
        let stream = UnixStream::connect(address.as_pathname().unwrap()).await;
        Self(BufReader::new(stream.unwrap()).lines())
    }

    async fn say(&mut self, message: Value) {
        let stream = self.0.get_mut().get_mut();
        let line = format!("{message}\n");
        stream.write_all(line.as_bytes()).await.unwrap();
    }

    async fn hear(&mut self) -> Value {
        let line = self.0.next_line().await.unwrap().unwrap();
        serde_json::from_str(&line).unwrap()
    }
}

/// Runs a session whose engine never ends by itself and has a child in its process group, as the
/// engine has the Lua executor. Two signals come, the second one after `flushes` or not.
async fn stop_twice(flushes: bool) {
    let directory = tempfile::tempdir().unwrap();
    let options = options(&directory);
    let mut engine = engine("sleep 60 & echo $!; wait");
    let mut child = String::new();
    let output = engine.process.stdout.take().unwrap();
    let mut output = BufReader::new(output);
    output.read_line(&mut child).await.unwrap();

    let (signals, received) = mpsc::unbounded_channel();
    let mut stops = Stops(received);
    let mut config = Peer::connect(&engine).await;
    let controls = Controls::open(&options).unwrap();
    let session = run_session(&mut engine, &options, controls, &mut stops);
    let config = async {
        config.say(json!({"type": "ready"})).await;
        signals.send(130).unwrap();
        assert_eq!(config.hear().await, json!({"type": "shutdown"}));
        let config = if flushes {
            config.say(json!({"type": "flushed"})).await;
            assert_eq!(config.hear().await, json!({"type": "flush_received"}));
            None
        } else {
            Some(config)
        };
        // Let `nefor` see that the channel is closed.
        tokio::time::sleep(Duration::from_millis(200)).await;
        signals.send(143).unwrap();
        config
    };
    let both = async { tokio::join!(session, config) };
    let ended = tokio::time::timeout(Duration::from_secs(10), both).await;
    let (code, _config) = ended.expect("a second signal ends nefor");
    assert_eq!(code.unwrap(), 143);

    // The child had the other end.
    let mut rest = String::new();
    let gone = output.read_line(&mut rest);
    let gone = tokio::time::timeout(Duration::from_secs(2), gone).await;
    gone.expect("the engine's child has ended too").unwrap();
}

#[tokio::test]
async fn a_second_signal_kills_an_engine_that_never_flushes() {
    stop_twice(false).await;
}

#[tokio::test]
async fn a_second_signal_kills_an_engine_that_closed_the_channel_but_never_exits() {
    stop_twice(true).await;
}

#[tokio::test]
async fn one_signal_during_a_one_shot_flush_lets_it_finish() {
    let directory = tempfile::tempdir().unwrap();
    let options = ExecOptions {
        one_shot: true,
        prompt: Some("hi".into()),
        ..options(&directory)
    };
    let mut engine = engine("sleep 0.5");
    let (signals, received) = mpsc::unbounded_channel();
    let mut stops = Stops(received);
    let mut config = Peer::connect(&engine).await;
    let controls = Controls::open(&options).unwrap();
    let session = run_session(&mut engine, &options, controls, &mut stops);
    let config = async move {
        config.say(json!({"type": "ready"})).await;
        let prompt = config.hear().await;
        // An answer to something else doesn't end it.
        config
            .say(json!({"type": "turn_finished", "request_ids": ["another"], "status": "error"}))
            .await;
        let id = &prompt["request_id"];
        config
            .say(json!({"type": "turn_finished", "request_ids": [id], "status": "success", "answer": "hi"}))
            .await;
        assert_eq!(config.hear().await, json!({"type": "shutdown"}));
        signals.send(130).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        config.say(json!({"type": "flushed"})).await;
        assert_eq!(config.hear().await, json!({"type": "flush_received"}));
        signals
    };
    let (code, _signals) = tokio::join!(session, config);
    assert_eq!(code.unwrap(), 0);
}

#[tokio::test]
async fn whoever_connects_is_shown_what_happened_before_and_then_what_happens() {
    let directory = tempfile::tempdir().unwrap();
    let options = options(&directory);
    let mut engine = engine("sleep 0.5");
    let (_signals, received) = mpsc::unbounded_channel();
    let mut stops = Stops(received);
    let mut config = Peer::connect(&engine).await;
    let controls = Controls::open(&options).unwrap();
    let session = run_session(&mut engine, &options, controls, &mut stops);
    let caller = async {
        config.say(json!({"type": "ready"})).await;
        let path = options.control_socket.as_ref().unwrap();
        let stream = UnixStream::connect(path).await.unwrap();
        let mut client = Peer(BufReader::new(stream).lines());
        assert_eq!(config.hear().await, json!({"type": "attach"}));
        config.say(json!({"type": "too early"})).await;
        for event in [json!({"type": "projection"}), json!({"type": "news"})] {
            config.say(event.clone()).await;
            assert_eq!(client.hear().await, event);
        }
        client.say(json!({"type": "stop"})).await;
        assert_eq!(config.hear().await, json!({"type": "shutdown"}));
        config.say(json!({"type": "flushed"})).await;
        assert_eq!(config.hear().await, json!({"type": "flush_received"}));
        drop(config);
    };
    let (code, ()) = tokio::join!(session, caller);
    assert_eq!(code.unwrap(), 0);
}
