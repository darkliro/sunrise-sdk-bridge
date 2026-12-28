//! Entity, damage, projectile, explosion, and food event bridge hooks.

use std::panic::{AssertUnwindSafe, catch_unwind};

use mod_api::Host;
use sunrise_plugin_sdk::combat::{DamageCause, DamageSource};
use sunrise_plugin_sdk::entity::{EntityId, SpawnReason};
use sunrise_plugin_sdk::event::{Cancellable, dispatch_event, dispatch_sub_event};
use sunrise_plugin_sdk::events::entity::{
    CreatureSpawnEvent, EntityDamageByEntityEvent, EntityDamageEvent, EntityDeathEvent,
    EntityExplodeEvent, EntityPickupItemEvent, EntitySpawnEvent, EntityTargetEvent,
    EntityTeleportEvent, FoodLevelChangeEvent, ProjectileHitEvent, TargetReason,
};
use sunrise_plugin_sdk::events::player::PlayerDeathEvent;
use sunrise_plugin_sdk::identity::{PlayerId, WorldId};
use sunrise_plugin_sdk::item::{ItemStack, MAX_STACK_SIZE, MaterialId};
use sunrise_plugin_sdk::pdc::NamespacedKey;
use sunrise_plugin_sdk::spatial::{BlockPos, Location};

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

fn dispatch_sub_cancellable<E: sunrise_plugin_sdk::event::SubEvent + Cancellable + 'static>(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut E,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_sub_event(ctx, event);
    }));
}

fn parse_key(raw: &str) -> NamespacedKey {
    NamespacedKey::parse(raw).unwrap_or_else(|_| NamespacedKey::minecraft_static("unknown"))
}

fn entity_id(raw: u32) -> EntityId {
    EntityId::new(u64::from(raw))
}

fn location_for(dimension: &str, pos: [f64; 3]) -> Location {
    Location::new(world_id_for(dimension), pos[0], pos[1], pos[2], 0.0, 0.0)
}

fn entity_world_and_block(
    host: &dyn Host,
    raw_id: i32,
    fallback_world: WorldId,
    fallback_pos: [f64; 3],
) -> (WorldId, BlockPos) {
    if raw_id > 0
        && let Some(entity) = host.entity(raw_id as u32)
    {
        let world = entity
            .level(host)
            .map(|level| world_id_for(level.dimension_id()))
            .unwrap_or(fallback_world);
        let pos = entity.position(host).unwrap_or(fallback_pos);
        return (
            world,
            BlockPos::new(
                pos[0].floor() as i32,
                pos[1].floor() as i32,
                pos[2].floor() as i32,
            ),
        );
    }
    (
        fallback_world,
        BlockPos::new(
            fallback_pos[0].floor() as i32,
            fallback_pos[1].floor() as i32,
            fallback_pos[2].floor() as i32,
        ),
    )
}

fn empty_item_stack() -> ItemStack {
    ItemStack::new(MaterialId::AIR, 0).expect("empty item stack is valid")
}

fn sdk_item_from_parts(
    host: &dyn Host,
    item: mod_api::ItemKey,
    count: u32,
    damage: u32,
) -> ItemStack {
    let material = item
        .id(host)
        .and_then(|name| MaterialId::parse(name).ok())
        .unwrap_or(MaterialId::AIR);
    let amount = count.min(u32::from(MAX_STACK_SIZE)) as u8;
    let stack = ItemStack::new(material, amount).unwrap_or_else(|_| empty_item_stack());
    if damage > 0 {
        stack.with_damage(damage)
    } else {
        stack
    }
}

fn sdk_item_from_view(host: &dyn Host, view: &mod_api::ItemStackView<'_>) -> ItemStack {
    sdk_item_from_parts(host, view.item(), view.count(), view.damage())
}

fn living_ref_for_id(host: &dyn Host, id: EntityId) -> Option<mod_api::LivingRef> {
    let raw = u32::try_from(id.as_u64()).ok()?;
    let entity = host.entity(raw)?;
    host.living(entity)
}

fn spawn_reason_to_sdk(reason: mod_api::SpawnReason) -> SpawnReason {
    match reason {
        mod_api::SpawnReason::Natural => SpawnReason::Natural,
        mod_api::SpawnReason::Spawner => SpawnReason::Spawner,
        mod_api::SpawnReason::TrialSpawner => SpawnReason::TrialSpawner,
        mod_api::SpawnReason::Reinforcement => SpawnReason::Reinforcements,
        mod_api::SpawnReason::Command => SpawnReason::Command,
        mod_api::SpawnReason::SpawnItemUse | mod_api::SpawnReason::Dispenser => SpawnReason::Egg,
        mod_api::SpawnReason::Breeding => SpawnReason::Breeding,
        mod_api::SpawnReason::Triggered | mod_api::SpawnReason::MobSummoned => SpawnReason::Plugin,
        mod_api::SpawnReason::Patrol | mod_api::SpawnReason::Event => SpawnReason::Raid,
        mod_api::SpawnReason::Conversion => SpawnReason::Cure,
        mod_api::SpawnReason::Structure
        | mod_api::SpawnReason::ChunkGeneration
        | mod_api::SpawnReason::Jockey
        | mod_api::SpawnReason::Bucket
        | mod_api::SpawnReason::Load
        | mod_api::SpawnReason::DimensionTravel => SpawnReason::Custom,
        _ => SpawnReason::Custom,
    }
}

fn damage_cause_from_type(damage_type: &str, by_entity: bool) -> DamageCause {
    match damage_type
        .strip_prefix("minecraft:")
        .unwrap_or(damage_type)
    {
        "in_wall" | "cramming" | "cactus" | "sweet_berry_bush" | "contact" => DamageCause::Contact,
        "mob_attack" | "mob_attack_no_aggro" | "player_attack" | "entity_attack" => {
            DamageCause::EntityAttack
        }
        "sweep_attack" | "entity_sweep_attack" => DamageCause::EntitySweepAttack,
        "arrow" | "trident" | "thrown" | "mob_projectile" | "spit" | "firework" | "fireworks"
        | "fireball" | "wither_skull" | "wind_charge" | "shulker_bullet" | "llama_spit" => {
            DamageCause::Projectile
        }
        "in_fire" | "on_fire" => DamageCause::Fire,
        "fire_tick" => DamageCause::FireTick,
        "hot_floor" => DamageCause::HotFloor,
        "lava" => DamageCause::Lava,
        "drown" => DamageCause::Drowning,
        "starve" => DamageCause::Starvation,
        "fall" | "stalagmite" => DamageCause::Fall,
        "fly_into_wall" => DamageCause::FlyIntoWall,
        "out_of_world" | "outside_border" => DamageCause::Void,
        "explosion" | "player_explosion" | "bad_respawn_point" | "entity_explosion" => {
            if by_entity {
                DamageCause::EntityExplosion
            } else {
                DamageCause::BlockExplosion
            }
        }
        "magic" | "indirect_magic" => DamageCause::Magic,
        "wither" => DamageCause::Wither,
        "dragon_breath" => DamageCause::DragonBreath,
        "dry_out" => DamageCause::Dryout,
        "freeze" => DamageCause::Freeze,
        "generic_kill" | "kill" => DamageCause::Kill,
        "sonic_boom" => DamageCause::SonicBoom,
        "mace_smash" => DamageCause::MaceSmash,
        "falling_block" | "falling_anvil" | "falling_stalactite" => DamageCause::FallingBlock,
        "lightning_bolt" | "lightning" => DamageCause::Lightning,
        "suffocate" => DamageCause::Suffocation,
        "thorns" => DamageCause::Thorns,
        "melting" => DamageCause::Melting,
        "suicide" => DamageCause::Suicide,
        _ => DamageCause::Custom,
    }
}

fn damage_source_from_hurt(source: &mod_api::HurtSource<'_>, world: &WorldId) -> DamageSource {
    let key = NamespacedKey::parse(source.damage_type)
        .unwrap_or_else(|_| NamespacedKey::minecraft_static("generic"));
    let causing = (source.causing > 0).then(|| EntityId::new(source.causing as u64));
    let direct = (source.direct > 0).then(|| EntityId::new(source.direct as u64));
    let location = source
        .position
        .map(|pos| Location::new(world.clone(), pos[0], pos[1], pos[2], 0.0, 0.0));
    DamageSource::new(key, causing, direct, location).unwrap_or_else(|_| {
        DamageSource::new(NamespacedKey::minecraft_static("generic"), None, None, None)
            .expect("generic damage source is valid")
    })
}

fn dispatch_damage_event(
    ctx: &mut ActiveBridgeContext<'_>,
    entity_raw: i32,
    source: &mod_api::HurtSource<'_>,
    fallback_pos: [f64; 3],
    container: &mut mod_api::DamageContainer<'_>,
    initial_cancelled: bool,
) -> (bool, f64) {
    let initial_damage = f64::from(container.new_damage());
    let fallback_world = world_id_for("minecraft:overworld");
    let (world, pos, cause, damage_source, damager) = {
        let (world, pos) = match ctx.shared_host() {
            Some(host_ref) => {
                entity_world_and_block(host_ref, entity_raw, fallback_world, fallback_pos)
            }
            None => (
                fallback_world,
                BlockPos::new(
                    fallback_pos[0].floor() as i32,
                    fallback_pos[1].floor() as i32,
                    fallback_pos[2].floor() as i32,
                ),
            ),
        };
        let by_entity = source.causing > 0 || source.direct > 0;
        let cause = damage_cause_from_type(source.damage_type, by_entity);
        let damage_source = damage_source_from_hurt(source, &world);
        let damager = if source.causing > 0 {
            Some(EntityId::new(source.causing as u64))
        } else if source.direct > 0 {
            Some(EntityId::new(source.direct as u64))
        } else {
            None
        };
        (world, pos, cause, damage_source, damager)
    };
    let victim_id = EntityId::new(entity_raw.max(0) as u64);
    if let Some(damager_id) = damager {
        let mut sdk_event = EntityDamageByEntityEvent {
            entity_id: victim_id,
            damager_id,
            world,
            pos,
            damage: initial_damage,
            final_damage: initial_damage,
            cause,
            source: damage_source,
            cancelled: initial_cancelled,
        };
        dispatch_sub_cancellable(ctx, &mut sdk_event);
        let chosen = if sdk_event.final_damage != initial_damage {
            sdk_event.final_damage
        } else {
            sdk_event.damage
        };
        return (sdk_event.cancelled, chosen);
    }
    let mut sdk_event = EntityDamageEvent {
        entity_id: victim_id,
        world,
        pos,
        damage: initial_damage,
        final_damage: initial_damage,
        cause,
        source: damage_source,
        cancelled: initial_cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    let chosen = if sdk_event.final_damage != initial_damage {
        sdk_event.final_damage
    } else {
        sdk_event.damage
    };
    (sdk_event.cancelled, chosen)
}

pub fn on_entity_join_level(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::EntityJoinLevelEvent<'_>,
) {
    let mut sdk_event = EntitySpawnEvent {
        entity_id: entity_id(event.subject.id().get()),
        entity_type: parse_key(event.kind),
        location: location_for(event.dimension, event.pos),
        loaded_from_disk: event.loaded_from_disk,
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
}

pub fn on_finalize_spawn(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::FinalizeSpawnEvent<'_>,
) {
    let mut sdk_event = CreatureSpawnEvent {
        entity_id: EntityId::new(0),
        entity_type: parse_key(event.kind),
        location: location_for(event.dimension, event.pos),
        spawn_reason: spawn_reason_to_sdk(event.reason),
        cancelled: event.spawn_cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.spawn_cancelled = sdk_event.cancelled;
}

pub fn on_living_death(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::LivingDeathEvent<'_>,
) {
    let _ = ctx
        .state
        .aux
        .inventory_tx
        .on_entity_death(entity_id(event.entity));
    let mut sdk_event = EntityDeathEvent {
        entity_id: entity_id(event.entity),
        entity_type: parse_key(event.kind),
        drops: Vec::new(),
        dropped_exp: 0,
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
    if event.kind == "minecraft:player" {
        let player = {
            let host = ctx.host();
            host.players()
                .server_players()
                .into_iter()
                .find(|player| {
                    player
                        .body(&*host)
                        .is_some_and(|body| body.id().get() == event.entity)
                })
                .map(|player| PlayerId::new(player.uuid()))
                .unwrap_or(PlayerId::new(0))
        };
        let mut death_event = PlayerDeathEvent {
            player,
            drops: sdk_event.drops,
            keep_inventory: false,
            dropped_exp: sdk_event.dropped_exp,
            death_message: None,
            cancelled: event.cancelled,
        };
        dispatch_cancellable(ctx, &mut death_event);
        event.cancelled = death_event.cancelled;
        let _ = ctx.state.aux.inventory_tx.on_player_death(player);
    }
}

pub fn on_living_incoming_damage(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::LivingIncomingDamageEvent<'_>,
) {
    let source = event.source;
    let fallback_pos = event.victim.position;
    let initial_cancelled = event.cancelled;
    let (cancelled, chosen) = dispatch_damage_event(
        ctx,
        event.entity,
        source,
        fallback_pos,
        &mut event.container,
        initial_cancelled,
    );
    event.cancelled = cancelled;
    if cancelled {
        let _ = event.container.set_new_damage(0.0);
    } else if chosen != f64::from(event.container.new_damage()) {
        let _ = event.container.set_new_damage(chosen as f32);
    }
}

pub fn on_living_damage_pre(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::LivingDamagePreEvent<'_>,
) {
    let source = event.source;
    let fallback_pos = source.position.unwrap_or([0.0; 3]);
    let (cancelled, chosen) = dispatch_damage_event(
        ctx,
        event.entity,
        source,
        fallback_pos,
        &mut event.container,
        false,
    );
    if cancelled {
        let _ = event.container.set_new_damage(0.0);
    } else if chosen != f64::from(event.container.new_damage()) {
        let _ = event.container.set_new_damage(chosen as f32);
    }
}

pub fn on_living_change_target(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::LivingChangeTargetEvent<'_>,
) {
    let initial_target = *event.new_target;
    let initial_target_id = initial_target.map(|target| entity_id(target.id().get()));
    let mut sdk_event = EntityTargetEvent {
        entity_id: entity_id(event.mob.entity().id().get()),
        target: initial_target_id,
        reason: TargetReason::Custom,
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
    if sdk_event.target != initial_target_id {
        *event.new_target = match (sdk_event.target, ctx.shared_host()) {
            (Some(id), Some(host_ref)) => living_ref_for_id(host_ref, id),
            _ => None,
        };
    }
}

pub fn on_entity_teleport(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::EntityTeleportEvent<'_>,
) {
    let world = world_id_for(event.dimension);
    let from = Location::new(
        world.clone(),
        event.from[0],
        event.from[1],
        event.from[2],
        0.0,
        0.0,
    );
    let to = Location::new(world, event.to[0], event.to[1], event.to[2], 0.0, 0.0);
    let mut sdk_event = EntityTeleportEvent {
        entity_id: entity_id(event.entity),
        from,
        to: Some(to),
        cancelled: false,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
}

pub fn on_item_picked_up(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::ItemPickedUpEvent<'_>,
) {
    let initial = *event.can_pickup;
    let player_entity = {
        let host = ctx.host();
        host.player(event.player)
            .and_then(|player| player.body(&*host))
            .map(|body| body.id().get())
            .unwrap_or(0)
    };
    let item = {
        let host = ctx.host();
        let host_ref: &dyn Host = &*host;
        event
            .item
            .with_stack(host_ref, |view| sdk_item_from_view(host_ref, &view))
            .unwrap_or_else(empty_item_stack)
    };
    let mut sdk_event = EntityPickupItemEvent {
        entity_id: entity_id(player_entity),
        item_entity_id: entity_id(event.item.entity().id().get()),
        item,
        remaining: 0,
        cancelled: initial == mod_api::TriState::False,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    *event.can_pickup = if sdk_event.cancelled {
        mod_api::TriState::False
    } else if initial == mod_api::TriState::False {
        mod_api::TriState::True
    } else {
        initial
    };
}

pub fn on_projectile_impact(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::ProjectileImpactEvent<'_>,
) {
    let hit_entity = event.entity.map(entity_id);
    let hit_block = event
        .entity
        .is_none()
        .then(|| BlockPos::new(event.block[0], event.block[1], event.block[2]));
    let mut sdk_event = ProjectileHitEvent {
        entity_id: entity_id(event.projectile),
        hit_entity,
        hit_block,
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
}

pub fn on_explosion_start(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::ExplosionStartEvent<'_>,
) {
    let mut sdk_event = {
        let host = ctx.host();
        let host_ref: &dyn Host = &*host;
        let dimension = event
            .explosion
            .dimension
            .id(host_ref)
            .unwrap_or("minecraft:overworld");
        let location = location_for(dimension, event.explosion.center);
        let entity_id = event
            .explosion
            .source
            .map(|source| entity_id(source.id().get()))
            .unwrap_or(EntityId::new(0));
        EntityExplodeEvent {
            entity_id,
            location,
            blocks: Vec::new(),
            yield_ratio: 1.0,
            cancelled: event.cancelled,
        }
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
}

pub fn on_food_level_changed(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::FoodLevelChangedEvent<'_>,
) {
    let player_entity = {
        let host = ctx.host();
        host.player(event.player)
            .and_then(|player| player.body(&*host))
            .map(|body| body.id().get())
            .unwrap_or(0)
    };
    let mut sdk_event = FoodLevelChangeEvent {
        entity_id: entity_id(player_entity),
        food_level: event.to,
        item: None,
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.to = sdk_event.food_level;
    event.cancelled = sdk_event.cancelled;
}
