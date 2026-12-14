use super::*;
use tokio::{
    io,
    time::{timeout, Duration},
};

#[tokio::test]
async fn process_lines_round_trip_beyond_sixteen_mib() {
    let mut broker = Broker::new();
    let peer = ProcessName::new("engine").unwrap();
    let (reader, writer) = io::duplex(64 * 1024);
    let id = broker.attach(
        Transport {
            reader: Box::pin(reader),
            writer: Box::pin(writer),
            exit: None,
        },
        peer.clone(),
        Role::Process {
            observer: ConnectionId::next(),
        },
    );
    let large = "x".repeat(16 * 1024 * 1024 + 1);
    let result = broker.command(
        ConnectionId::next(),
        BusCommand::Deliver {
            request_id: std::num::NonZeroU64::MIN,
            peer,
            lines: vec![large.clone(), "next".into()],
        },
    );
    assert!(matches!(
        result,
        BusFrame::ProcessResult { error: None, .. }
    ));
    for expected in [large.as_str(), "next"] {
        let (source, message) = timeout(Duration::from_secs(2), broker.inbound.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(source, id);
        assert!(matches!(message, ConnectionInbound::Line(line) if line == expected));
    }
}
