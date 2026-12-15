//! World and shutdown bridge hooks.

use crate::ActiveBridgeContext;

pub fn on_server_stopping(ctx: &mut ActiveBridgeContext<'_>, _event: &mut mod_api::ServerStoppingEvent) {
    let _ = ctx.host();
}
