//! In-process events for the Lua executor. They stay inside the executor and
//! never reach the message bus or a plugin.

pub mod bus;

pub use bus::{EventBus, EventHandler, EventName, EventPayload, SubscriptionId, TICK};
