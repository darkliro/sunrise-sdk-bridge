//! Server lifecycle event bridge hooks.

use std::panic::{AssertUnwindSafe, catch_unwind};

use sunrise_plugin_sdk::event::dispatch_event_observe;
use sunrise_plugin_sdk::events::server::{PluginDisableEvent, ServerLoadEvent, ServerLoadType};
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::server::TickPhase;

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
    if !tick_end {
        crate::host::worlds::set_tick_phase(TickPhase::PreTick);
        ctx.state.aux.folia.begin_tick();
        return;
    }
    crate::host::worlds::set_tick_phase(TickPhase::PostTick);
    ctx.state.scheduler.tick();
    let mut folia = std::mem::take(&mut ctx.state.aux.folia);
    folia.tick_with(ctx);
    ctx.state.aux.folia = folia;

    let mut batch = std::mem::take(&mut ctx.state.aux.batch);
    let _ = batch.flush_to(ctx.host());
    ctx.state.aux.batch = batch;

    ctx.state.aux.effect.tick();
    let mut effect = std::mem::take(&mut ctx.state.aux.effect);
    let _ = effect.flush_to(ctx.host());
    ctx.state.aux.effect = effect;

    ctx.state.aux.display.tick();
    let mut display = std::mem::take(&mut ctx.state.aux.display);
    let _ = display.flush_to(ctx.host());
    ctx.state.aux.display = display;

    ctx.state.aux.hologram.tick();
    let mut hologram = std::mem::take(&mut ctx.state.aux.hologram);
    let _ = hologram.flush_to(ctx.host());
    ctx.state.aux.hologram = hologram;

    let mut feedback = std::mem::take(&mut ctx.state.aux.feedback);
    let _ = feedback.flush_to(ctx.host());
    ctx.state.aux.feedback = feedback;
}

pub fn on_server_started(
    ctx: &mut ActiveBridgeContext<'_>,
    _event: &mut mod_api::ServerStartedEvent,
) {
    let mut event = ServerLoadEvent::new(ServerLoadType::Startup);
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_event_observe(ctx, &mut event);
    }));
}

pub fn on_permissions_changed(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::PermissionsChangedEvent<'_>,
) {
    if event.cancelled {
        return;
    }
    let player = PlayerId::new(event.player);
    ctx.state
        .aux
        .permissions
        .sync_native_op_level(player, event.new);
    if event.new.level() > 0 {
        ctx.state.aux.operators.add(player);
    } else {
        ctx.state.aux.operators.remove(player);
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
