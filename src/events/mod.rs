//! Native event hook adapters split by event family.

pub mod block;
pub mod entity;
pub mod inventory;
pub mod player;
pub mod server;
pub mod world;

pub use player::{on_player_logged_in, on_player_login};
pub(crate) use server::disable_plugins_on_stop;
pub use server::{on_server_stopping, on_server_tick, on_server_tick_phase};
