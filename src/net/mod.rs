//! Network speed and delay between two of your own machines.
//!
//! The client opens every connection, so only the server's firewall needs a
//! rule: one port, TCP and UDP. See `docs/net.md` for the method.

pub mod client;
pub mod live;
pub mod probe;
pub mod proto;
pub mod server;
pub(crate) mod sys;
mod transfer;

/// Not registered with IANA as of 2026-12-24, and below the usual ephemeral range.
pub const DEFAULT_PORT: u16 = 28470;
