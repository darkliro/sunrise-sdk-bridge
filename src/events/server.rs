//! Server lifecycle event bridge hooks.

use std::panic::{AssertUnwindSafe, catch_unwind};

use sunrise_plugin_sdk::event::dispatch_event_observe;
use sunrise_plugin_sdk::events::server::PluginDisableEvent;

use crate::runtime::{ActiveBridgeContext, PluginManagerGuard};

pub fn on_server_tick(ctx: &mut ActiveBridgeContext<'_>, event: &mut mod_api::ServerTickEvent<'_>) {
    let tick_end = matches!(&event.phase, mod_api::ServerTickPhase::ServerTickEnd { .. });
    on_server_tick_phase(ctx, tick_end);
}

pub fn on_server_tick_phase(ctx: &mut ActiveBridgeContext<'_>, tick_end: bool) {
    if !ctx.state.booted {
        ctx.state.booted = true;
        let mut guard = PluginManagerGuard::take(ctx);
        let PluginManagerGuard {
            ctx: inner_ctx,
            plugins,
        } = &mut guard;
        if let Some(plugins) = plugins.as_mut() {
            let _ = plugins.enable_all(&mut **inner_ctx);
        }
    }
    if tick_end {
        ctx.state.scheduler.tick();
    }
}

pub fn on_server_stopping(
    ctx: &mut ActiveBridgeContext<'_>,
    _event: &mut mod_api::ServerStoppingEvent,
) {
    disable_plugins_on_stop(ctx);
}

pub(crate) fn disable_plugins_on_stop(ctx: &mut ActiveBridgeContext<'_>) {
    let names: Vec<String> = ctx
        .state
        .plugins
        .enabled_plugins()
        .into_iter()
        .map(str::to_owned)
        .collect();
    let mut guard = PluginManagerGuard::take(ctx);
    let PluginManagerGuard {
        ctx: inner_ctx,
        plugins,
    } = &mut guard;
    for name in names {
        let mut event = PluginDisableEvent::new(name.clone());
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _ = dispatch_event_observe(&mut **inner_ctx, &mut event);
        }));
        let _ = catch_unwind(AssertUnwindSafe(|| {
            if let Some(plugins) = plugins.as_mut() {
                let _ = plugins.disable_plugin(&name, &mut **inner_ctx);
            }
        }));
    }
}
