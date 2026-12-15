//! Command registration bridge hooks.

use crate::ActiveBridgeContext;

pub fn register_commands(
    ctx: &mut ActiveBridgeContext<'_>,
    _event: &mut mod_api::RegisterCommandsEvent<'_>,
) {
    let _ = ctx.host();
}
