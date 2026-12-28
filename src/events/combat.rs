//! Combat event bridge adapters.

use std::panic::{AssertUnwindSafe, catch_unwind};

use sunrise_plugin_sdk::entity::EntityId;
use sunrise_plugin_sdk::event::{Cancellable, dispatch_event};
use sunrise_plugin_sdk::events::ActionSource;
use sunrise_plugin_sdk::events::combat::{
    CriticalHitEvent as SdkCriticalHitEvent, ExplosionKnockbackEvent as SdkExplosionKnockbackEvent,
    KnockbackEvent as SdkKnockbackEvent, PlayerVelocityEvent as SdkPlayerVelocityEvent,
    SweepAttackEvent as SdkSweepAttackEvent,
};
use sunrise_plugin_sdk::events::entity::ProjectileLaunchEvent;
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::spatial::{Location, Vec3};

use crate::host::players::player_by_entity;
use crate::host::worlds::world_id_for;
use crate::runtime::ActiveBridgeContext;

fn dispatch_cancellable<E: Cancellable + 'static>(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut E,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_event(ctx, event);
    }));
}

fn raw_entity_id(raw: i32) -> Option<EntityId> {
    (raw > 0).then_some(EntityId::new(raw as u64))
}

fn action_source_from_entity(ctx: &ActiveBridgeContext<'_>, raw: i32) -> ActionSource {
    let Some(entity) = raw_entity_id(raw) else {
        return ActionSource::Unknown;
    };
    let Some(host) = ctx.server_host_ref() else {
        return ActionSource::Unknown;
    };
    match player_by_entity(host, entity) {
        Some(player) => ActionSource::Player(player),
        None => ActionSource::Entity(entity),
    }
}

fn acting_player_entity(ctx: &mut ActiveBridgeContext<'_>) -> Option<(PlayerId, EntityId)> {
    let host = ctx.host();
    let actor = host.players().acting_player()?;
    let player = PlayerId::new(actor.uuid());
    let entity = actor
        .body(&*host)
        .map(|body| EntityId::new(u64::from(body.id().get())))?;
    Some((player, entity))
}

fn knockback_velocity(strength: f32, x: f64, z: f64) -> Vec3 {
    let strength = f64::from(strength);
    Vec3::new(-x * strength, 0.0, -z * strength)
}

fn write_knockback_velocity(velocity: Vec3, event: &mut mod_api::LivingKnockbackEvent<'_>) {
    if !velocity.x.is_finite() || !velocity.z.is_finite() {
        return;
    }
    let horizontal = (velocity.x * velocity.x + velocity.z * velocity.z).sqrt();
    if horizontal <= f64::EPSILON {
        event.strength = 0.0;
        event.x = 0.0;
        event.z = 0.0;
        return;
    }
    event.strength = horizontal as f32;
    event.x = -velocity.x / horizontal;
    event.z = -velocity.z / horizontal;
}

pub fn on_living_knockback(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::LivingKnockbackEvent<'_>,
) {
    let entity_id = EntityId::new(u64::try_from(event.entity).unwrap_or(0));
    let attacker = raw_entity_id(event.attacker);
    let source_raw = if event.source.causing > 0 {
        event.source.causing
    } else if event.source.direct > 0 {
        event.source.direct
    } else {
        event.attacker
    };
    let source = action_source_from_entity(&*ctx, source_raw);
    let initial_velocity = knockback_velocity(event.strength, event.x, event.z);
    let mut sdk_event = SdkKnockbackEvent::new(entity_id, initial_velocity);
    sdk_event.attacker = attacker;
    sdk_event.source = source;
    sdk_event.cancelled = event.cancelled;
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
    if sdk_event.velocity != initial_velocity && !sdk_event.cancelled {
        write_knockback_velocity(sdk_event.velocity, event);
    }
}

pub fn on_explosion_knockback(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::ExplosionKnockbackEvent<'_>,
) {
    let velocity = *event.knockback_velocity;
    let entity_id = match event.entity {
        Some(raw) => EntityId::new(u64::from(raw)),
        None => acting_player_entity(ctx)
            .map(|(_, entity)| entity)
            .unwrap_or_else(|| EntityId::new(0)),
    };
    let mut sdk_event = SdkExplosionKnockbackEvent::new(
        entity_id,
        Vec3::new(velocity[0], velocity[1], velocity[2]),
    );
    dispatch_cancellable(ctx, &mut sdk_event);
    *event.knockback_velocity = if sdk_event.cancelled {
        [0.0; 3]
    } else {
        [
            sdk_event.velocity.x,
            sdk_event.velocity.y,
            sdk_event.velocity.z,
        ]
    };
}

pub fn on_player_velocity(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::PlayerVelocityEvent<'_>,
) {
    let mut sdk_event = SdkPlayerVelocityEvent::new(
        PlayerId::new(event.player),
        Vec3::new(event.velocity[0], event.velocity[1], event.velocity[2]),
    );
    dispatch_cancellable(ctx, &mut sdk_event);
}

pub fn on_critical_hit(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::CriticalHitEvent<'_>,
) {
    let (player, attacker) = acting_player_entity(ctx)
        .map(|(player, entity)| (Some(player), entity))
        .unwrap_or((None, EntityId::new(0)));
    let mut sdk_event = SdkCriticalHitEvent::new(attacker, 0.0);
    sdk_event.critical = event.critical;
    sdk_event.damage_multiplier = f64::from(event.damage_multiplier);
    sdk_event.source = match player {
        Some(player) => ActionSource::Player(player),
        None => ActionSource::Unknown,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.critical = sdk_event.critical && !sdk_event.cancelled;
    event.damage_multiplier = sdk_event.damage_multiplier as f32;
}

pub fn on_sweep_attack(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::SweepAttackEvent<'_>,
) {
    let player = acting_player_entity(ctx)
        .map(|(player, _)| player)
        .unwrap_or(PlayerId::new(0));
    let source = if player.as_u128() == 0 {
        ActionSource::Unknown
    } else {
        ActionSource::Player(player)
    };
    let mut sdk_event = SdkSweepAttackEvent::new(player, 0.0);
    sdk_event.source = source;
    sdk_event.cancelled = event.cancelled;
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
    if sdk_event.cancelled {
        event.sweeping = false;
    }
}

pub fn dispatch_projectile_launch(
    ctx: &mut ActiveBridgeContext<'_>,
    shooter: Option<EntityId>,
    projectile: EntityId,
    _projectile_type: &str,
    _origin: Location,
    velocity: [f64; 3],
) -> bool {
    let mut sdk_event = ProjectileLaunchEvent {
        entity_id: projectile,
        shooter,
        velocity: Vec3::new(velocity[0], velocity[1], velocity[2]),
        cancelled: false,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    sdk_event.cancelled
}

// mod_api@608da278 has no native projectile_launch hook; this mirrors its historical shape.
pub fn on_projectile_launch(
    ctx: &mut ActiveBridgeContext<'_>,
    player: Option<u128>,
    _name: &str,
    entity: u32,
    kind: &str,
) -> bool {
    let (shooter, origin, velocity) = match ctx.server_host_ref() {
        Some(host) => {
            let shooter = player.and_then(|uuid| {
                host.player(uuid)
                    .and_then(|player| player.body(host))
                    .map(|body| EntityId::new(u64::from(body.id().get())))
            });
            let entity_ref = host.entity(entity);
            let origin = entity_ref
                .map(|entity| {
                    let world = entity
                        .level(host)
                        .map(|level| world_id_for(level.dimension_id()))
                        .unwrap_or_else(|| world_id_for("minecraft:overworld"));
                    let [x, y, z] = entity.position(host).unwrap_or([0.0; 3]);
                    Location::at(world, x, y, z)
                })
                .unwrap_or_else(|| {
                    Location::at(world_id_for("minecraft:overworld"), 0.0, 0.0, 0.0)
                });
            let velocity = entity_ref
                .and_then(|entity| entity.delta_movement(host))
                .unwrap_or([0.0; 3]);
            (shooter, origin, velocity)
        }
        None => (
            None,
            Location::at(world_id_for("minecraft:overworld"), 0.0, 0.0, 0.0),
            [0.0; 3],
        ),
    };
    dispatch_projectile_launch(
        ctx,
        shooter,
        EntityId::new(u64::from(entity)),
        kind,
        origin,
        velocity,
    )
}
