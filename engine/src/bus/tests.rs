use super::*;
use tokio::{
    io,
    time::{timeout, Duration},
};

#[tokio::test]
async fn process_lines_round_trip_beyond_sixteen_mib() {
    let (controller, _client) = io::duplex(128);
    let (read, write) = io::split(controller);
    let mut broker = Bus::new(
        Transport {
            stderr: None,
            group: None,
            reader: Box::pin(read),
            writer: Box::pin(write),
            exit: Box::pin(std::future::pending()),
        },
        ProcessName::new("initial").unwrap(),
    );
    let peer = ProcessName::new("engine").unwrap();
    let (reader, writer) = io::duplex(64 * 1024);
    let id = ConnectionId::next();
    broker.attach(
        id,
        Transport {
            stderr: None,
            group: None,
            reader: Box::pin(reader),
            writer: Box::pin(writer),
            exit: Box::pin(std::future::pending()),
        },
        peer.clone(),
    );
    let large = "x".repeat(16 * 1024 * 1024 + 1);
    let result = broker.command(BusCommand::Deliver {
        request_id: std::num::NonZeroU64::MIN,
        peer,
        lines: vec![large.clone(), "next".into()],
    });
    assert!(matches!(
        result,
        BusFrame::ProcessResult { error: None, .. }
    ));
    for expected in [large.as_str(), "next"] {
        let (source, message) = timeout(Duration::from_secs(2), broker.inbound.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(source, (id, Framing::Stdout));
        assert!(matches!(message, ConnectionInbound::Line(line) if line == expected));
    }
}
