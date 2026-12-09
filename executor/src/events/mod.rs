//! Engine-internal event bus.
//!
//! An in-process bus for the executor's own events, such as ticks. Plugins
//! never observe it: they see NCP messages carried by the engine instead.

pub mod bus;

pub use bus::{EventBus, EventHandler, EventName, EventPayload, SubscriptionId, TICK};
