//! What the provider plugins share: an HTTPS client that trusts the system's
//! certificates, and Server-Sent Events decoding.

pub mod http;
pub mod sse;
