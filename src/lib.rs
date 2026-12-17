#![forbid(unsafe_code)]

//! Bridge between the Sunrise native mod API and the Sunrise plugin SDK.

pub mod capabilities;
pub mod commands;
pub mod events;
mod hooks;
pub mod host;
pub mod runtime;
pub mod scheduler;
pub mod smod;
pub mod state;
pub mod views;

pub use runtime::{ActiveBridgeContext, BridgeMod};
pub use state::BridgeState;
