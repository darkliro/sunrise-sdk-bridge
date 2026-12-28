//! World, chunk, weather, lightning, and portal event bridge hooks.

use std::panic::{AssertUnwindSafe, catch_unwind};

use sunrise_plugin_sdk::entity::EntityId;
use sunrise_plugin_sdk::event::{Cancellable, dispatch_event, dispatch_event_observe};
use sunrise_plugin_sdk::events::chunk::{ChunkLoadEvent, ChunkUnloadEvent};
use sunrise_plugin_sdk::events::world::{
    LightningStrikeCause, LightningStrikeEvent, PortalCreateEvent, PortalCreateReason,
    SpawnChangeEvent, ThunderChangeEvent, WeatherChangeEvent, WorldLoadEvent, WorldSaveEvent,
    WorldUnloadEvent,
};
use sunrise_plugin_sdk::spatial::{BlockPos, ChunkPos, Location};
use sunrise_plugin_sdk::world::WorldUuid;

use crate::host::worlds::world_id_for;
use crate::runtime::ActiveBridgeContext;

fn dispatch_observe<E: 'static>(ctx: &mut ActiveBridgeContext<'_>, event: &mut E) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_event_observe(ctx, event);
    }));
}

fn dispatch_cancellable<E: sunrise_plugin_sdk::event::Cancellable + 'static>(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut E,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_event(ctx, event);
    }));
}

pub fn on_level_load(ctx: &mut ActiveBridgeContext<'_>, event: &mut mod_api::LevelLoadEvent<'_>) {
    let mut sdk_event = WorldLoadEvent::new(world_id_for(event.dimension));
    dispatch_observe(ctx, &mut sdk_event);
}

pub fn on_level_save(ctx: &mut ActiveBridgeContext<'_>, event: &mut mod_api::LevelSaveEvent<'_>) {
    let mut sdk_event = WorldSaveEvent::new(world_id_for(event.dimension));
    dispatch_observe(ctx, &mut sdk_event);
}

pub fn on_level_tick_pre(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::LevelTickPreEvent,
) {
    ctx.state.aux.metrics.on_level_tick_pre(event.level);
}

pub fn on_level_tick_post(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::LevelTickPostEvent,
) {
    let level = event.level;
    let crate::runtime::ActiveBridgeContext { host, state, .. } = ctx;
    if let crate::runtime::BridgeHost::Server(server) = host {
        state.aux.metrics.on_level_tick_post(&**server, level);
    }
}

pub fn on_world_saved(ctx: &mut ActiveBridgeContext<'_>, event: &mut mod_api::WorldSavedEvent) {
    let wait = event.wait;
    if let Some(host) = ctx.host.as_server_mut() {
        let host_ref: &dyn mod_api::ServerHost = &*host;
        ctx.state.aux.snapshot.on_world_saved(host_ref, wait);
    }
}

pub fn on_level_unload(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::LevelUnloadEvent<'_>,
) {
    let world = world_id_for(event.dimension);
    let _ = ctx
        .state
        .aux
        .inventory_tx
        .on_world_unload(WorldUuid::for_world_id(&world));
    let mut sdk_event = WorldUnloadEvent::new(world);
    dispatch_cancellable(ctx, &mut sdk_event);
}

pub fn on_chunk_load(ctx: &mut ActiveBridgeContext<'_>, event: &mut mod_api::ChunkLoadEvent<'_>) {
    let mut sdk_event = ChunkLoadEvent::new(
        world_id_for(event.dimension),
        ChunkPos::new(event.chunk[0], event.chunk[1]),
        event.new,
    );
    dispatch_observe(ctx, &mut sdk_event);
}

pub fn on_chunk_unload(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::ChunkUnloadEvent<'_>,
) {
    let mut sdk_event = ChunkUnloadEvent::new(
        world_id_for(event.dimension),
        ChunkPos::new(event.chunk[0], event.chunk[1]),
        true,
    );
    dispatch_observe(ctx, &mut sdk_event);
}

pub fn on_weather_change(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::WeatherChangeEvent<'_>,
) {
    let world = world_id_for(event.dimension);
    let mut weather = WeatherChangeEvent::new(world.clone(), event.raining);
    weather.set_cancelled(event.cancelled);
    dispatch_cancellable(ctx, &mut weather);
    let mut thunder = ThunderChangeEvent::new(world, event.thundering);
    thunder.set_cancelled(event.cancelled);
    dispatch_cancellable(ctx, &mut thunder);
    event.cancelled = weather.is_cancelled() || thunder.is_cancelled();
}

fn lightning_cause_from_str(cause: &str) -> LightningStrikeCause {
    match cause {
        "weather" => LightningStrikeCause::Weather,
        "trident" => LightningStrikeCause::Trident,
        "command" => LightningStrikeCause::Command,
        _ => LightningStrikeCause::Custom,
    }
}

pub fn on_lightning_strike(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::LightningStrikeEvent<'_>,
) {
    let world = world_id_for("minecraft:overworld");
    let location = Location::at(
        world.clone(),
        f64::from(event.pos[0]),
        f64::from(event.pos[1]),
        f64::from(event.pos[2]),
    );
    let mut sdk_event = LightningStrikeEvent::new(
        world,
        EntityId::new(0),
        location,
        lightning_cause_from_str(event.cause),
    );
    sdk_event.set_cancelled(event.cancelled);
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.is_cancelled();
}

pub fn on_portal_create(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::PortalCreateEvent<'_>,
) {
    let world = world_id_for(event.dimension);
    let reason = if event.dimension == "minecraft:the_end" {
        PortalCreateReason::EndPlatform
    } else {
        PortalCreateReason::NetherPair
    };
    let mut sdk_event = PortalCreateEvent::new(
        world,
        vec![BlockPos::new(event.pos[0], event.pos[1], event.pos[2])],
        reason,
        None,
    );
    dispatch_cancellable(ctx, &mut sdk_event);
}

pub fn on_spawn_change(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::SpawnChangeEvent<'_>,
) {
    let world = world_id_for(event.dimension);
    let location = Location::new(
        world.clone(),
        f64::from(event.pos[0]),
        f64::from(event.pos[1]),
        f64::from(event.pos[2]),
        event.angle[0],
        event.angle[1],
    );
    let mut sdk_event = SpawnChangeEvent::new(world, location.clone(), location);
    dispatch_observe(ctx, &mut sdk_event);
}
