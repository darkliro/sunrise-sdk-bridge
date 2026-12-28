//! Server lifecycle event bridge hooks.

use std::panic::{AssertUnwindSafe, catch_unwind};

use sunrise_plugin_sdk::event::dispatch_event_observe;
use sunrise_plugin_sdk::events::server::{PluginDisableEvent, ServerLoadEvent, ServerLoadType};
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::lifecycle::PluginLogger;
use sunrise_plugin_sdk::server::TickPhase;

use crate::host::cleanup_plugin_aux;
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
    let tick = ctx.state.aux.folia.current_tick().saturating_add(1);
    if !tick_end {
        crate::host::worlds::set_tick_phase(TickPhase::PreTick);
        ctx.state.aux.folia.begin_tick();
        ctx.state.aux.metrics.on_server_tick_start(tick);
        ctx.state.aux.faults.begin_tick(tick);
        ctx.state
            .aux
            .faults
            .touch_heartbeat(tick, crate::host::audit::unix_millis());
        process_fault_governance(ctx);
        return;
    }
    crate::host::worlds::set_tick_phase(TickPhase::PostTick);
    ctx.state.scheduler.tick();
    ctx.state.aux.metrics.on_server_tick_end();
    ctx.state
        .aux
        .faults
        .touch_heartbeat(tick, crate::host::audit::unix_millis());
    let due = ctx.state.aux.folia.take_due_tasks(tick);
    let out = due.run(ctx);
    ctx.state.aux.folia.finish_due(out);

    ctx.state.aux.effect.tick();
    ctx.state.aux.display.tick();
    ctx.state.aux.hologram.tick();
    if ctx.state.aux.chunk_world.pending_job_count() > 0 {
        let _ = ctx.state.aux.chunk_world.tick_pregen();
    }

    let Some(host) = ctx.host.as_server_mut() else {
        return;
    };
    let aux = &mut ctx.state.aux;
    if aux.batch.pending_batch_count() > 0 {
        let _ = aux.batch.flush_to(host);
    }
    let _ = aux.chunk_world.flush_to(host);
    let _ = aux.effect.flush_to(host);
    let _ = aux.display.flush_to(host);
    let _ = aux.hologram.flush_to(host);
    if !aux.network.sent_messages().is_empty() {
        let _ = aux.network.flush_to(host);
    }
    let _ = aux.feedback.flush_to(host);
    let _ = aux.advancement.flush_to(host);
    let _ = aux.chat.flush_to(host);
    let _ = aux.profile.flush_to(host);
    aux.snapshot.flush_to(host);
    let _ = aux.audit.flush();
    process_fault_governance(ctx);
}

fn process_fault_governance(ctx: &mut ActiveBridgeContext<'_>) {
    ctx.state.harvest_event_faults();
    let unloads = ctx.state.aux.faults.take_deferred_unloads();
    if unloads.is_empty() {
        return;
    }
    let mut guard = PluginManagerGuard::take(ctx);
    let PluginManagerGuard {
        ctx: inner_ctx,
        plugins,
    } = &mut guard;
    for name in unloads {
        let mut event = PluginDisableEvent::new(name.clone());
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _ = dispatch_event_observe(&mut **inner_ctx, &mut event);
        }));
        let _ = catch_unwind(AssertUnwindSafe(|| {
            if let Some(plugins) = plugins.as_mut() {
                let _ = plugins.disable_plugin(&name, &mut **inner_ctx);
            }
        }));
        let _ = catch_unwind(AssertUnwindSafe(|| {
            cleanup_plugin_aux(inner_ctx, &name);
        }));
    }
}

pub fn on_server_started(
    ctx: &mut ActiveBridgeContext<'_>,
    _event: &mut mod_api::ServerStartedEvent,
) {
    if let Err(error) = ctx.state.aux.escrow.recover_on_startup() {
        let message = format!("escrow WAL recovery failed: {error}");
        ctx.state.aux.logger.error("sunrise-sdk-bridge", &message);
        ctx.state.aux.escrow.note_recovery_error(message);
    }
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

pub fn on_server_stopping(ctx: &mut ActiveBridgeContext<'_>) {
    disable_plugins_on_stop(ctx);
    ctx.state.aux.faults.begin_drain();
    if let Some(host) = ctx.host.as_server_mut() {
        let aux = &mut ctx.state.aux;
        let _ = aux.advancement.flush_to(host);
        let _ = aux.chat.flush_to(host);
        let _ = aux.profile.flush_to(host);
        let _ = aux.hologram.flush_to(host);
        let _ = aux.display.flush_to(host);
        let _ = aux.effect.flush_to(host);
        aux.snapshot.flush_to(host);
        let _ = aux.audit.flush();
    }
    ctx.state.aux.faults.complete_drain();
}

pub fn on_server_stopped(
    ctx: &mut ActiveBridgeContext<'_>,
    _event: &mut mod_api::ServerStoppedEvent,
) {
    ctx.state.aux.snapshot.server_stopped();
    ctx.state.aux.faults.stop();
    if let Some(host) = ctx.host.as_server_mut() {
        let aux = &mut ctx.state.aux;
        let _ = aux.chat.flush_to(host);
        let _ = aux.profile.flush_to(host);
        let _ = aux.audit.flush();
    }
    let _ = ctx.state.aux.profile.save_directory();
    let _ = ctx.state.aux.audit.flush();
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
