//! Server tick bridge hooks.

use crate::ActiveBridgeContext;

pub fn on_server_tick(ctx: &mut ActiveBridgeContext<'_>, _event: &mut mod_api::ServerTickEvent<'_>) {
    let _ = ctx.host();
}
