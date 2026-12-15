//! Host and player lifecycle bridge hooks.

use crate::ActiveBridgeContext;

pub fn on_player_logged_in(
    ctx: &mut ActiveBridgeContext<'_>,
    _event: &mut mod_api::PlayerLoggedInEvent<'_>,
) {
    let _ = ctx.host();
}
