//! In-process events for the Lua executor. Plugins see NCP messages carried by
//! the engine, not these events.

pub mod bus;

pub use bus::{EventBus, EventHandler, EventName, EventPayload, SubscriptionId, TICK};
