//! Native mod API hook entry points delegating to events and commands.

use mod_api::{Hooks, ServerHost};
use sunrise_plugin_sdk::identity::PlayerId;

use crate::runtime::BridgeMod;
use crate::{commands, events};

#[mod_api::sunrise_mod]
impl Hooks for BridgeMod {
    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut mod_api::ServerTickEvent<'_>) {
        let tick_end = matches!(&event.phase, mod_api::ServerTickPhase::ServerTickEnd { .. });
        let _ = self.dispatch_hook(
            host,
            "bridge",
            |ctx| events::on_server_tick_phase(ctx, tick_end),
            move || Box::new(move |ctx| events::on_server_tick_phase(ctx, tick_end)),
        );
    }

    fn register_commands(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::RegisterCommandsEvent<'_>,
    ) {
        let _ = self.dispatch_hook(
            host,
            "bridge",
            |ctx| commands::register_commands(ctx, event),
            || Box::new(|_ctx: &mut crate::ActiveBridgeContext<'_>| {}),
        );
    }

    fn player_logged_in(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoggedInEvent<'_>,
    ) {
        let player = PlayerId(event.player);
        let _ = self.dispatch_hook(
            host,
            "bridge",
            |ctx| events::on_player_login(ctx, player),
            move || Box::new(move |ctx| events::on_player_login(ctx, player)),
        );
    }

    fn server_stopping(&self, host: &mut dyn ServerHost, event: &mut mod_api::ServerStoppingEvent) {
        let _ = self.dispatch_hook(
            host,
            "bridge",
            |ctx| events::on_server_stopping(ctx, event),
            || Box::new(events::disable_plugins_on_stop),
        );
    }
}
