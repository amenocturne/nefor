//! Acceptance and hosted lead fixtures share one canonical peer per MAG process.
use serde_json::{Map, Value};
use tokio::io::DuplexStream;
use tokio::process::Child;

#[path = "provider_round.process.rs"]
mod pump;
pub(crate) use pump::{attach_with_routing, ProcessStream};

pub(crate) fn attach(
    child: &mut Child,
    kind: &'static str,
    root: Option<&'static str>,
) -> (DuplexStream, ProcessStream) {
    attach_with_backend(child, kind, root, |_| {})
}

pub(crate) fn attach_with_backend(
    child: &mut Child,
    kind: &'static str,
    root: Option<&'static str>,
    observe: impl FnMut(&Map<String, Value>) + Send + 'static,
) -> (DuplexStream, ProcessStream) {
    attach_with_routing(child, kind, root, observe, |_| true)
}
