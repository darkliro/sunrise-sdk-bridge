//! Block event bridge hooks.

use std::panic::{AssertUnwindSafe, catch_unwind};

use sunrise_plugin_sdk::block_data::BlockFace;
use sunrise_plugin_sdk::component::Component;
use sunrise_plugin_sdk::entity::{EntityId, EquipmentSlot};
use sunrise_plugin_sdk::event::{Cancellable, dispatch_event, dispatch_event_observe};
use sunrise_plugin_sdk::events::block::{
    BlockBreakEvent, BlockBurnEvent, BlockDispenseEvent, BlockExplodeEvent, BlockFadeEvent,
    BlockFormEvent, BlockFromToEvent, BlockGrowEvent, BlockIgniteEvent, BlockPistonExtendEvent,
    BlockPistonRetractEvent, BlockPlaceEvent, BlockSpreadEvent, LeavesDecayEvent, SignChangeEvent,
};
use sunrise_plugin_sdk::identity::{PlayerId, WorldId};
use sunrise_plugin_sdk::item::{ItemStack, MaterialId};
use sunrise_plugin_sdk::spatial::{BlockPos, Vec3};
use sunrise_plugin_sdk::world::{BlockState, WorldUuid};

use crate::host::worlds::{level_for_world, world_id_for};
use crate::runtime::ActiveBridgeContext;
use crate::views::{
    mod_block_state_to_sdk, mod_block_state_to_sdk_level, sdk_block_state_to_mod_level,
};

fn block_pos(pos: mod_api::BlockPos) -> BlockPos {
    BlockPos::new(pos.x, pos.y, pos.z)
}

fn block_pos_from_array(pos: [i32; 3]) -> BlockPos {
    BlockPos::new(pos[0], pos[1], pos[2])
}

fn world_id_for_dimension(dimension: mod_api::LevelDimension) -> WorldId {
    world_id_for(dimension.key().id())
}

fn block_face_from_direction(direction: [i32; 3]) -> BlockFace {
    match (
        direction[0].signum(),
        direction[1].signum(),
        direction[2].signum(),
    ) {
        (0, 1, 0) => BlockFace::Up,
        (0, -1, 0) => BlockFace::Down,
        (1, 0, 0) => BlockFace::East,
        (-1, 0, 0) => BlockFace::West,
        (0, 0, 1) => BlockFace::South,
        (0, 0, -1) => BlockFace::North,
        _ => BlockFace::Self_,
    }
}

fn block_face_between(from: BlockPos, to: BlockPos) -> BlockFace {
    block_face_from_direction([to.x - from.x, to.y - from.y, to.z - from.z])
}

fn state_at(ctx: &mut ActiveBridgeContext<'_>, world: &WorldId, pos: BlockPos) -> BlockState {
    let Some(level) = level_for_world(&*ctx.host(), world) else {
        return BlockState::air();
    };
    level
        .block_state(&*ctx.host(), [pos.x, pos.y, pos.z])
        .map(|state| mod_block_state_to_sdk(&*ctx.host(), state))
        .unwrap_or_else(BlockState::air)
}

fn level_state_at(level: &dyn mod_api::LevelHost, pos: BlockPos) -> BlockState {
    level
        .block_state([pos.x, pos.y, pos.z])
        .map(|state| mod_block_state_to_sdk_level(level, state))
        .unwrap_or_else(BlockState::air)
}

fn entity_world(host: &dyn mod_api::Host, entity: mod_api::EntityRef) -> WorldId {
    entity
        .level(host)
        .map(|level| world_id_for(level.dimension_id()))
        .unwrap_or_else(|| world_id_for("minecraft:overworld"))
}

fn player_for_entity(host: &dyn mod_api::ServerHost, entity: mod_api::EntityRef) -> PlayerId {
    host.players()
        .server_players()
        .into_iter()
        .find(|player| {
            player
                .body(host)
                .is_some_and(|body| body.entity().id() == entity.id())
        })
        .map(|player| PlayerId::new(player.uuid()))
        .unwrap_or(PlayerId::new(0))
}

fn item_stack_from_id(id: &str) -> ItemStack {
    let material = MaterialId::parse(id).unwrap_or(MaterialId::AIR);
    ItemStack::new(material, 1).unwrap_or_else(|_| {
        ItemStack::new(MaterialId::AIR, 1).expect("one air item is a valid stack")
    })
}

fn dispatch_cancellable<E: Cancellable + 'static>(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut E,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_event(ctx, event);
    }));
}

fn dispatch_observe<E: 'static>(ctx: &mut ActiveBridgeContext<'_>, event: &mut E) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let _ = dispatch_event_observe(ctx, event);
    }));
}

pub fn on_break_block(ctx: &mut ActiveBridgeContext<'_>, event: &mut mod_api::BreakBlockEvent<'_>) {
    let (player, world) = {
        let host = ctx.host();
        match host.players().acting_player() {
            Some(actor) => {
                let world = actor
                    .body(&*host)
                    .and_then(|body| body.entity().level(&*host))
                    .map(|level| world_id_for(level.dimension_id()))
                    .unwrap_or_else(|| world_id_for("minecraft:overworld"));
                (PlayerId::new(actor.uuid()), world)
            }
            None => (PlayerId::new(0), world_id_for("minecraft:overworld")),
        }
    };
    let _ = ctx.state.aux.inventory_tx.on_block_change(
        WorldUuid::for_world_id(&world),
        block_pos_from_array(event.pos),
    );
    let block = mod_block_state_to_sdk(ctx.host(), event.state);
    let initial_exp = *event.exp_to_drop;
    let mut sdk_event = BlockBreakEvent {
        pos: block_pos_from_array(event.pos),
        world,
        block,
        player,
        drop_items: true,
        exp_to_drop: initial_exp.unwrap_or(0),
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
    if sdk_event.exp_to_drop != initial_exp.unwrap_or(0) {
        *event.exp_to_drop = Some(sdk_event.exp_to_drop);
    }
}

pub fn on_entity_place(ctx: &mut ActiveBridgeContext<'_>, event: &mut mod_api::EntityPlaceEvent) {
    let world = match event.placer {
        Some(entity) => entity_world(&*ctx.host(), entity),
        None => world_id_for("minecraft:overworld"),
    };
    let player = match event.placer {
        Some(entity) => player_for_entity(&*ctx.host(), entity),
        None => PlayerId::new(0),
    };
    let pos = block_pos(event.pos);
    let block = mod_block_state_to_sdk(ctx.host(), event.state);
    let replaced_state = state_at(ctx, &world, pos);
    let mut sdk_event = BlockPlaceEvent {
        pos,
        world,
        block,
        replaced_state,
        player,
        hand: EquipmentSlot::Hand,
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
}

pub fn on_block_burn(
    ctx: &mut ActiveBridgeContext<'_>,
    level: &dyn mod_api::LevelHost,
    event: &mut mod_api::BlockBurnEvent,
) {
    let world = world_id_for_dimension(event.dimension);
    let pos = block_pos(event.pos);
    let block = level_state_at(level, pos);
    let mut sdk_event = BlockBurnEvent {
        pos,
        world,
        block,
        igniting_block: None,
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
}

pub fn on_block_ignite(
    ctx: &mut ActiveBridgeContext<'_>,
    level: &dyn mod_api::LevelHost,
    event: &mut mod_api::BlockIgniteEvent<'_>,
) {
    let world = world_id_for_dimension(event.dimension);
    let pos = block_pos(event.pos);
    let block = level_state_at(level, pos);
    let igniting_entity = match (event.player, ctx.server_host_ref()) {
        (Some(uuid), Some(host)) => host
            .players()
            .server_players()
            .into_iter()
            .find(|player| player.uuid() == uuid)
            .and_then(|player| player.body(host))
            .map(|body| EntityId::new(u64::from(body.id().get()))),
        _ => None,
    };
    let mut sdk_event = BlockIgniteEvent {
        pos,
        world,
        block,
        igniting_block: None,
        igniting_entity,
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
}

pub fn on_explosion_start(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::ExplosionStartEvent<'_>,
) {
    let explosion = event.explosion;
    let world = world_id_for(
        explosion
            .dimension
            .id(&*ctx.host())
            .unwrap_or("minecraft:overworld"),
    );
    let pos = BlockPos::new(
        explosion.center[0].floor() as i32,
        explosion.center[1].floor() as i32,
        explosion.center[2].floor() as i32,
    );
    let block = state_at(ctx, &world, pos);
    let mut sdk_event = BlockExplodeEvent {
        pos,
        world,
        block,
        affected_blocks: Vec::new(),
        yield_ratio: 1.0,
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
}

pub fn on_explosion_detonate(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::ExplosionDetonateEvent<'_>,
) {
    let world = world_id_for(event.dimension);
    let pos = BlockPos::new(
        event.center[0].floor() as i32,
        event.center[1].floor() as i32,
        event.center[2].floor() as i32,
    );
    let block = state_at(ctx, &world, pos);
    let affected_blocks = event
        .blocks
        .iter()
        .map(|pos| block_pos_from_array(*pos))
        .collect();
    let mut sdk_event = BlockExplodeEvent {
        pos,
        world,
        block,
        affected_blocks,
        yield_ratio: 1.0,
        cancelled: false,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    if sdk_event.cancelled {
        event.blocks.clear();
    } else {
        *event.blocks = sdk_event
            .affected_blocks
            .iter()
            .map(|pos| [pos.x, pos.y, pos.z])
            .collect();
    }
}

pub fn on_block_grow_feature(
    ctx: &mut ActiveBridgeContext<'_>,
    level: &dyn mod_api::LevelHost,
    event: &mut mod_api::BlockGrowFeatureEvent<'_>,
) {
    let world = world_id_for_dimension(event.dimension);
    let pos = block_pos(event.pos);
    let old_state = level_state_at(level, pos);
    let new_state = old_state.clone();
    let mut sdk_event = BlockGrowEvent {
        pos,
        world,
        old_state,
        new_state,
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
}

pub fn on_block_spread(
    ctx: &mut ActiveBridgeContext<'_>,
    level: &dyn mod_api::LevelHost,
    event: &mut mod_api::BlockSpreadEvent<'_>,
) {
    let world = world_id_for_dimension(event.dimension);
    let source = block_pos(event.from);
    let to = block_pos(event.to);
    if event.kind == "fluid" {
        let block = level_state_at(level, source);
        let mut sdk_event = BlockFromToEvent {
            from: source,
            to,
            world,
            block,
            face: block_face_between(source, to),
            cancelled: event.cancelled,
        };
        dispatch_cancellable(ctx, &mut sdk_event);
        event.cancelled = sdk_event.cancelled;
        return;
    }
    let new_state = level_state_at(level, source);
    let mut sdk_event = BlockSpreadEvent {
        source,
        pos: to,
        world,
        new_state,
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
}

pub fn on_block_fade(
    ctx: &mut ActiveBridgeContext<'_>,
    level: &dyn mod_api::LevelHost,
    event: &mut mod_api::BlockFadeEvent,
) {
    let world = world_id_for_dimension(event.dimension);
    let pos = block_pos(event.pos);
    let old_state = mod_block_state_to_sdk_level(level, event.from);
    let new_state = mod_block_state_to_sdk_level(level, event.to);
    let mut sdk_event = BlockFadeEvent {
        pos,
        world,
        old_state,
        new_state,
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
}

pub fn on_block_form(
    ctx: &mut ActiveBridgeContext<'_>,
    level: &dyn mod_api::LevelHost,
    event: &mut mod_api::BlockFormEvent,
) {
    let world = world_id_for_dimension(event.dimension);
    let pos = block_pos(event.pos);
    let old_state = mod_block_state_to_sdk_level(level, event.from);
    let new_state = mod_block_state_to_sdk_level(level, event.to);
    let mut sdk_event = BlockFormEvent {
        pos,
        world,
        old_state,
        new_state,
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
}

fn piston_is_sticky(level: &dyn mod_api::LevelHost, pos: BlockPos) -> bool {
    level_state_at(level, pos)
        .material
        .to_string()
        .contains("sticky_piston")
}

fn piston_blocks(push: &[mod_api::BlockPos]) -> Vec<BlockPos> {
    push.iter().map(|pos| block_pos(*pos)).collect()
}

pub fn on_piston_pre(
    ctx: &mut ActiveBridgeContext<'_>,
    level: &dyn mod_api::LevelHost,
    event: &mut mod_api::PistonPreEvent<'_>,
) {
    let world = world_id_for_dimension(event.dimension);
    let pos = block_pos(event.piston);
    let direction = block_face_from_direction(event.direction);
    let blocks = piston_blocks(event.push);
    let is_sticky = piston_is_sticky(level, pos);
    if event.extending {
        let mut sdk_event = BlockPistonExtendEvent {
            pos,
            world,
            direction,
            blocks,
            is_sticky,
            cancelled: event.cancelled,
        };
        dispatch_cancellable(ctx, &mut sdk_event);
        event.cancelled = sdk_event.cancelled;
    } else {
        let mut sdk_event = BlockPistonRetractEvent {
            pos,
            world,
            direction,
            blocks,
            is_sticky,
            cancelled: event.cancelled,
        };
        dispatch_cancellable(ctx, &mut sdk_event);
        event.cancelled = sdk_event.cancelled;
    }
}

pub fn on_piston_post(
    ctx: &mut ActiveBridgeContext<'_>,
    level: &dyn mod_api::LevelHost,
    event: &mut mod_api::PistonPostEvent<'_>,
) {
    let world = world_id_for_dimension(event.dimension);
    let pos = block_pos(event.piston);
    let direction = block_face_from_direction(event.direction);
    let blocks = piston_blocks(event.push);
    let is_sticky = piston_is_sticky(level, pos);
    if event.extending {
        let mut sdk_event = BlockPistonExtendEvent {
            pos,
            world,
            direction,
            blocks,
            is_sticky,
            cancelled: false,
        };
        dispatch_observe(ctx, &mut sdk_event);
    } else {
        let mut sdk_event = BlockPistonRetractEvent {
            pos,
            world,
            direction,
            blocks,
            is_sticky,
            cancelled: false,
        };
        dispatch_observe(ctx, &mut sdk_event);
    }
}

pub fn on_sign_changed(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::SignChangedEvent<'_>,
) {
    let lines = std::array::from_fn(|index| {
        Component::text(event.lines.get(index).cloned().unwrap_or_default())
    });
    let mut sdk_event = SignChangeEvent {
        pos: block_pos_from_array(event.pos),
        world: world_id_for(event.dimension),
        player: PlayerId::new(event.player),
        lines,
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    *event.lines = sdk_event
        .lines
        .iter()
        .map(|line| line.to_plain_text())
        .collect();
    event.cancelled = sdk_event.cancelled;
}

pub fn on_leaves_decay(
    ctx: &mut ActiveBridgeContext<'_>,
    level: &dyn mod_api::LevelHost,
    event: &mut mod_api::LeavesDecayEvent,
) {
    let world = world_id_for_dimension(event.dimension);
    let pos = block_pos(event.pos);
    let block = level_state_at(level, pos);
    let mut sdk_event = LeavesDecayEvent {
        pos,
        world,
        block,
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
}

pub fn on_block_dispense_armor(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::BlockDispenseArmorEvent<'_>,
) {
    let mut sdk_event = BlockDispenseEvent {
        pos: block_pos_from_array(event.pos),
        world: world_id_for(event.dimension),
        item: item_stack_from_id(event.item),
        velocity: Vec3::new(0.0, 0.0, 0.0),
        cancelled: false,
    };
    dispatch_observe(ctx, &mut sdk_event);
}

pub fn on_block_failed_dispense(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::BlockFailedDispenseEvent<'_>,
) {
    let mut sdk_event = BlockDispenseEvent {
        pos: block_pos_from_array(event.pos),
        world: world_id_for(event.dimension),
        item: item_stack_from_id(event.item),
        velocity: Vec3::new(0.0, 0.0, 0.0),
        cancelled: false,
    };
    dispatch_observe(ctx, &mut sdk_event);
}

pub fn on_fluid_place_block(
    ctx: &mut ActiveBridgeContext<'_>,
    level: &dyn mod_api::LevelHost,
    event: &mut mod_api::FluidPlaceBlockEvent<'_>,
) {
    let world = world_id_for_dimension(event.dimension);
    let from = block_pos(event.liquid_pos);
    let to = block_pos(event.pos);
    let initial_block = mod_block_state_to_sdk_level(level, event.state);
    let mut sdk_event = BlockFromToEvent {
        from,
        to,
        world,
        block: initial_block.clone(),
        face: block_face_between(from, to),
        cancelled: event.cancelled,
    };
    dispatch_cancellable(ctx, &mut sdk_event);
    event.cancelled = sdk_event.cancelled;
    if sdk_event.block != initial_block
        && let Some(new_state) = sdk_block_state_to_mod_level(level, &sdk_event.block)
    {
        *event.new_state = new_state;
    }
}
