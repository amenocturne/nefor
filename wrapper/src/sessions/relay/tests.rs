use super::*;
use tokio::io::{duplex, AsyncReadExt as _, DuplexStream};
use tokio::task::LocalSet;

/// The other ends of a terminal: what the person does, and what is on the screen.
struct Person {
    types: Option<UnboundedSender<String>>,
    sees: UnboundedReceiver<Vec<u8>>,
}

/// A terminal that ends like `end` once nothing more can be typed.
fn terminal(end: io::Result<()>) -> (Terminal, Person) {
    let (types, inputs) = unbounded_channel();
    let (display, sees) = unbounded_channel();
    let closed = types.downgrade();
    let task = spawn_local(async move {
        while closed.strong_count() > 0 {
            tokio::task::yield_now().await;
        }
        end
    });
    let terminal = Terminal {
        inputs,
        display,
        task: Some(task),
    };
    let types = Some(types);
    (terminal, Person { types, sees })
}

async fn hear(config: &mut DuplexStream, expected: &[u8]) {
    let mut heard = vec![0; expected.len()];
    config.read_exact(&mut heard).await.unwrap();
    assert_eq!(heard, expected);
}

const HANDOFF: &[u8] = b"{\"next_session\":{\"resume\":\"saved\",\"request_id\":\"resume-4\"}}\n";

#[tokio::test]
async fn lines_go_both_ways_and_a_handoff_keeps_what_is_typed_for_the_next_session() {
    let session = async {
        let (mut terminal, mut person) = terminal(Ok(()));
        let (stream, mut config) = duplex(8192);
        let mut next = None;
        let config = async {
            let shown = b" { \"z\": null, \"event\": { \"next_session\": \"\xc3\xa9\" } } \n";
            config.write_all(shown).await.unwrap();
            assert_eq!(person.sees.recv().await.unwrap(), shown);
            let types = person.types.as_ref().unwrap();
            types.send("submitted\n".into()).unwrap();
            hear(&mut config, b"submitted\n").await;
            config.write_all(HANDOFF).await.unwrap();
            hear(&mut config, ACCEPTED).await;
            types.send("typed in between".into()).unwrap();
            drop(config);
        };
        let (relayed, ()) = tokio::join!(relay(stream, &mut terminal, &mut next), config);
        relayed.unwrap();
        assert!(person.sees.is_empty(), "the handoff was shown");
        assert_eq!(terminal.inputs.recv().await.unwrap(), "typed in between");
        let resumed = Session {
            resume: Some("saved".into()),
            request_id: Some("resume-4".into()),
        };
        assert_eq!(next, Some(resumed));
    };
    LocalSet::new().run_until(session).await;
}

#[tokio::test]
async fn the_config_is_told_that_the_person_left_after_all_they_did() {
    let session = async {
        let (mut terminal, mut person) = terminal(Ok(()));
        // The pipe is full until the config reads.
        let (stream, mut config) = duplex(1);
        let types = person.types.take().unwrap();
        types.send("the last\n".into()).unwrap();
        drop(types);
        let config = async {
            hear(&mut config, &[b"the last\n", QUIT].concat()).await;
            drop(config);
        };
        let mut next = None;
        let (relayed, ()) = tokio::join!(relay(stream, &mut terminal, &mut next), config);
        relayed.unwrap();
        terminal.close().await.unwrap();
    };
    LocalSet::new().run_until(session).await;
}

#[tokio::test]
async fn a_terminal_that_failed_is_an_error_and_nobody_has_left() {
    let session = async {
        let (mut terminal, mut person) = terminal(Err(io::Error::other("broken")));
        person.types = None;
        let (stream, mut config) = duplex(8192);
        let relayed = relay(stream, &mut terminal, &mut None).await;
        assert_eq!(relayed.unwrap_err().to_string(), "terminal: broken");
        let mut heard = Vec::new();
        config.read_to_end(&mut heard).await.unwrap();
        assert!(heard.is_empty());
    };
    LocalSet::new().run_until(session).await;
}

#[tokio::test]
async fn an_engine_that_is_gone_is_no_error_here() {
    let session = async {
        for last in ["", "{\"half\":"] {
            let (mut terminal, person) = terminal(Ok(()));
            let (stream, mut config) = duplex(8192);
            config.write_all(last.as_bytes()).await.unwrap();
            drop(config);
            person
                .types
                .as_ref()
                .unwrap()
                .send("typed\n".into())
                .unwrap();
            relay(stream, &mut terminal, &mut None).await.unwrap();
            assert!(person.sees.is_empty(), "half a line was shown");
        }
    };
    LocalSet::new().run_until(session).await;
}
