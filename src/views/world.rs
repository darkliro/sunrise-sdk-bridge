//! SDK `World` view over a scoped bridge host borrow.

use std::ops::ControlFlow;

use mod_api::{
    BlockFace as ModBlockFace, BlockSide, BlockUpdateFlags, ClipBlock, ClipFluid, CollisionContext,
    Compound, ExplodeError, ExplosionInteraction, ExplosionSettings, Heightmap, Host,
    HostTransaction, Identifier, ItemResource, ItemStack as ModItemStack, JavaString, LevelRef,
    LevelWriteError, RemovalReason, ServerHost, StackWriteError, Tag,
};
use sunrise_plugin_sdk::block_data::BlockFace;
use sunrise_plugin_sdk::entity::{Entity, EntityId, LivingEntity};
use sunrise_plugin_sdk::environment::{
    Difficulty, Environment, GameRuleValue, WeatherState, WorldBorder,
};
use sunrise_plugin_sdk::error::{SdkError, SdkResult};
use sunrise_plugin_sdk::identity::{PlayerId, WorldId};
use sunrise_plugin_sdk::inventory::{Inventory, InventoryKind};
use sunrise_plugin_sdk::item::ItemStack;
use sunrise_plugin_sdk::nbt::NbtCompound;
use sunrise_plugin_sdk::pdc::{NamespacedKey, PdcValue, PersistentDataContainer};
use sunrise_plugin_sdk::spatial::{BlockPos, ChunkPos, Location, Vec3};
use sunrise_plugin_sdk::world::{
    BlockState, ContainerWorld, EntitySnapshot, MAX_RAY_TRACE_DISTANCE, RayTraceHit, World,
};
use sunrise_plugin_sdk::world_services::BoundingBox;

use super::entity::{mod_stack_view_to_sdk, nbt_compound_to_mod};
use super::{
    EntityView, mod_block_state_to_sdk, mod_rule_to_sdk, parse_block_state, sdk_block_state_to_mod,
    sdk_rule_to_mod,
};
use crate::host::worlds::{default_world_border, world_id_for};

/// SDK `World` view over a scoped bridge host borrow and a live level handle.
pub struct WorldView<'a> {
    host: &'a mut dyn ServerHost,
    level: LevelRef,
    id: WorldId,
    world_border: WorldBorder,
}

impl<'a> WorldView<'a> {
    pub fn new(host: &'a mut dyn ServerHost, level: LevelRef) -> Self {
        let id = world_id_for(level.dimension_id());
        let world_border = default_world_border();
        Self {
            host,
            level,
            id,
            world_border,
        }
    }
}

impl World for WorldView<'_> {
    fn id(&self) -> &WorldId {
        &self.id
    }

    fn get_block(&self, pos: BlockPos) -> BlockState {
        self.level
            .block_state(&*self.host, [pos.x, pos.y, pos.z])
            .map(|state| mod_block_state_to_sdk(&*self.host, state))
            .unwrap_or_else(|| parse_block_state("minecraft:air"))
    }

    fn set_block(&mut self, pos: BlockPos, state: BlockState) -> SdkResult<()> {
        let mod_state = sdk_block_state_to_mod(&*self.host, &state)
            .ok_or_else(|| SdkError::InvalidArgument("unknown block state".to_owned()))?;
        let flags = BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS;
        match self
            .level
            .set_block(&mut *self.host, [pos.x, pos.y, pos.z], mod_state, flags)
        {
            Ok(true) => Ok(()),
            Ok(false) => Err(SdkError::Unsupported("block write was refused".to_owned())),
            Err(error) => Err(level_write_error("block write", error)),
        }
    }

    fn highest_block_y(&self, x: i32, z: i32) -> i32 {
        let mut height = 0;
        let _ = self.level.visit_surface_heights(
            &*self.host,
            &[(x, z)],
            Heightmap::WorldSurface,
            &mut |_, value| {
                height = value.unwrap_or(0);
                ControlFlow::Continue(())
            },
        );
        height
    }

    fn is_chunk_loaded(&self, chunk: ChunkPos) -> bool {
        self.level
            .chunk_ref(&*self.host, [chunk.x, chunk.z])
            .map(|chunk_ref| chunk_ref.loaded(&*self.host))
            .unwrap_or(false)
    }

    fn entities_in_box(&self, bounds: &BoundingBox) -> Vec<EntitySnapshot> {
        let min = bounds.min();
        let max = bounds.max();
        let lo = [f64::from(min.x), f64::from(min.y), f64::from(min.z)];
        let hi = [
            f64::from(max.x) + 1.0,
            f64::from(max.y) + 1.0,
            f64::from(max.z) + 1.0,
        ];
        let host = &*self.host;
        let mut found = Vec::new();
        let _ = self.level.visit_entities_in(host, lo, hi, &mut |entity| {
            let Some(kind) = sdk_entity_kind(host, entity) else {
                return ControlFlow::Continue(());
            };
            let Some([x, y, z]) = entity.position(host) else {
                return ControlFlow::Continue(());
            };
            let [yaw, pitch] = entity.rotation(host).unwrap_or([0.0, 0.0]);
            let location = Location::new(self.id.clone(), x, y, z, yaw, pitch);
            if bounds.contains(location.block_pos()) {
                found.push(EntitySnapshot::new(
                    u64::from(entity.id().get()),
                    kind,
                    location,
                ));
            }
            ControlFlow::Continue(())
        });
        found
    }

    fn environment(&self) -> Environment {
        match self.level.dimension_id() {
            "minecraft:the_nether" => Environment::Nether,
            "minecraft:the_end" => Environment::TheEnd,
            "minecraft:overworld" => Environment::Normal,
            _ => Environment::Custom,
        }
    }

    fn difficulty(&self) -> Difficulty {
        match self
            .level
            .difficulty(&*self.host)
            .unwrap_or("normal")
            .to_ascii_lowercase()
            .as_str()
        {
            "peaceful" => Difficulty::Peaceful,
            "easy" => Difficulty::Easy,
            "hard" => Difficulty::Hard,
            _ => Difficulty::Normal,
        }
    }

    fn set_difficulty(&mut self, _difficulty: Difficulty) {
        // Native mod API exposes difficulty only as a read.
    }

    fn time(&self) -> i64 {
        self.level.day_time(&*self.host).unwrap_or(0)
    }

    fn set_time(&mut self, ticks: i64) {
        let _ = self.level.set_clock_time(&mut *self.host, ticks);
    }

    fn full_time(&self) -> i64 {
        self.level.game_time(&*self.host).unwrap_or(0)
    }

    fn weather(&self) -> WeatherState {
        match self.level.weather(&*self.host) {
            Some((_rain, thunder)) if thunder > 0.0 => WeatherState::Thunder { duration_ticks: 0 },
            Some((rain, _thunder)) if rain > 0.0 => WeatherState::Rain { duration_ticks: 0 },
            _ => WeatherState::Clear { duration_ticks: 0 },
        }
    }

    fn set_weather(&mut self, weather: WeatherState) {
        let (clear_ticks, weather_ticks, raining, thundering) = match weather {
            WeatherState::Clear { duration_ticks } => {
                (duration_ticks.min(i32::MAX as u32) as i32, 0, false, false)
            }
            WeatherState::Rain { duration_ticks } => {
                (0, duration_ticks.min(i32::MAX as u32) as i32, true, false)
            }
            WeatherState::Thunder { duration_ticks } => {
                (0, duration_ticks.min(i32::MAX as u32) as i32, true, true)
            }
            _ => (0, 0, false, false),
        };
        let _ = self.level.set_weather(
            &mut *self.host,
            clear_ticks,
            weather_ticks,
            raining,
            thundering,
        );
    }

    fn game_rule(&self, name: &str) -> Option<GameRuleValue> {
        self.level
            .game_rule(&*self.host, name)
            .ok()
            .flatten()
            .map(mod_rule_to_sdk)
    }

    fn set_game_rule(&mut self, name: &str, value: GameRuleValue) -> SdkResult<()> {
        if self
            .level
            .set_game_rule(&mut *self.host, name, sdk_rule_to_mod(value))
        {
            Ok(())
        } else {
            Err(SdkError::Unsupported(
                "game rule write was refused".to_owned(),
            ))
        }
    }

    fn world_border(&self) -> &WorldBorder {
        &self.world_border
    }

    fn set_world_border(&mut self, border: WorldBorder) {
        let _ = self
            .level
            .set_world_border_center(&mut *self.host, [border.center_x(), border.center_z()]);
        let _ = self
            .level
            .set_world_border_size(&mut *self.host, border.size(), 0);
        let _ = self.level.set_world_border_damage(
            &mut *self.host,
            border.damage_amount(),
            border.damage_buffer(),
        );
        let _ = self.level.set_world_border_warning(
            &mut *self.host,
            border.warning_distance(),
            border.warning_time(),
        );
        self.world_border = border;
    }

    fn spawn_entity(&mut self, kind: NamespacedKey, location: Location) -> SdkResult<EntityId> {
        let kind = kind.to_string();
        match self.level.summon(
            &mut *self.host,
            &kind,
            [location.x, location.y, location.z],
            Compound::new(),
        ) {
            Ok(Some(entity)) => Ok(EntityId::new(u64::from(entity.id().get()))),
            Ok(None) => Err(SdkError::PluginError(format!(
                "the host did not spawn {kind}"
            ))),
            Err(error) => Err(level_write_error("spawn entity", error)),
        }
    }

    fn spawn_entity_with_data(
        &mut self,
        kind: &str,
        location: Location,
        data: Option<Vec<u8>>,
    ) -> SdkResult<EntityId> {
        let nbt = match data {
            None => Compound::new(),
            Some(bytes) => {
                let nbt = NbtCompound::from_bytes(&bytes).map_err(|error| {
                    SdkError::InvalidArgument(format!("invalid entity data: {error}"))
                })?;
                nbt_compound_to_mod(&nbt)
            }
        };
        match self.level.summon(
            &mut *self.host,
            kind,
            [location.x, location.y, location.z],
            nbt,
        ) {
            Ok(Some(entity)) => Ok(EntityId::new(u64::from(entity.id().get()))),
            Ok(None) => Err(SdkError::PluginError(format!(
                "the host did not spawn {kind}"
            ))),
            Err(error) => Err(level_write_error("spawn entity", error)),
        }
    }

    fn drop_item(&mut self, location: Location, item: ItemStack) -> SdkResult<EntityId> {
        let native_stack = sdk_stack_to_mod(&*self.host, &item)?;
        match self.level.spawn_item(
            &mut *self.host,
            location.x,
            location.y,
            location.z,
            native_stack,
            10,
        ) {
            Ok(Some(entity)) => Ok(EntityId::new(u64::from(entity.id().get()))),
            Ok(None) => Err(SdkError::Unsupported("item drop was refused".to_owned())),
            Err(error) => Err(stack_write_error("item drop", error)),
        }
    }

    fn create_explosion(
        &mut self,
        location: Location,
        power: f32,
        set_fire: bool,
        break_blocks: bool,
    ) -> SdkResult<()> {
        if !power.is_finite() || power < 0.0 {
            return Err(SdkError::InvalidArgument(format!(
                "explosion power must be finite and non-negative, got {power}"
            )));
        }
        let interaction = if break_blocks {
            ExplosionInteraction::Block
        } else {
            ExplosionInteraction::None
        };
        self.level
            .explode(
                &mut *self.host,
                None,
                [location.x, location.y, location.z],
                power,
                set_fire,
                interaction,
                ExplosionSettings::default(),
            )
            .map_err(explode_error)
    }

    fn strike_lightning(&mut self, location: Location, effect_only: bool) -> SdkResult<EntityId> {
        let at = [location.x, location.y, location.z];
        if !self
            .level
            .strike_lightning(&mut *self.host, at, effect_only)
        {
            return Err(SdkError::Unsupported(
                "lightning strike was refused".to_owned(),
            ));
        }
        let host = &*self.host;
        let mut found = None;
        let _ = self.level.visit_entities_in(
            host,
            [location.x - 4.0, location.y - 4.0, location.z - 4.0],
            [location.x + 4.0, location.y + 4.0, location.z + 4.0],
            &mut |entity| {
                if entity_has_kind(host, entity, "minecraft:lightning_bolt") {
                    found = Some(EntityId::new(u64::from(entity.id().get())));
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            },
        );
        // Native strike reports acceptance without an entity handle; 0 marks an unexposed bolt.
        Ok(found.unwrap_or_else(|| EntityId::new(0)))
    }

    fn biome(&self, pos: BlockPos) -> NamespacedKey {
        self.level
            .biome_at(&*self.host, [pos.x, pos.y, pos.z])
            .and_then(|raw| NamespacedKey::parse(&raw).ok())
            .unwrap_or_else(|| NamespacedKey::minecraft_static("plains"))
    }

    fn ray_trace(
        &self,
        start: Location,
        direction: Vec3,
        max_distance: f64,
    ) -> Option<RayTraceHit> {
        if !max_distance.is_finite() || max_distance < 0.0 {
            return None;
        }
        if !start.x.is_finite() || !start.y.is_finite() || !start.z.is_finite() {
            return None;
        }
        let direction = direction.normalized()?;
        let reach = max_distance.min(MAX_RAY_TRACE_DISTANCE);
        let origin = [start.x, start.y, start.z];
        let end = [
            origin[0] + direction.x * reach,
            origin[1] + direction.y * reach,
            origin[2] + direction.z * reach,
        ];
        let block_hit = self.ray_trace_blocks(start.clone(), direction, max_distance);
        let block_distance = block_hit.as_ref().map(|hit| {
            let dx = hit.hit_location.x - origin[0];
            let dy = hit.hit_location.y - origin[1];
            let dz = hit.hit_location.z - origin[2];
            (dx * dx + dy * dy + dz * dz).sqrt()
        });
        let entity_hit = self
            .level
            .ray_trace_nearest_entity(&*self.host, origin, end, 0.0, None, &mut |_| true)
            .ok()
            .flatten()
            .filter(|hit| block_distance.is_none_or(|block| hit.distance < block));
        match entity_hit {
            Some(hit) => {
                let location = Location::at(
                    self.id.clone(),
                    hit.location[0],
                    hit.location[1],
                    hit.location[2],
                );
                let block_pos = BlockPos::new(
                    location.block_pos().x,
                    location.block_pos().y,
                    location.block_pos().z,
                );
                Some(RayTraceHit::entity(
                    EntityId::new(u64::from(hit.entity.id().get())),
                    block_pos,
                    location,
                    entered_face(direction),
                ))
            }
            None => block_hit,
        }
    }

    fn ray_trace_blocks(
        &self,
        start: Location,
        direction: Vec3,
        max_distance: f64,
    ) -> Option<RayTraceHit> {
        if !max_distance.is_finite() || max_distance < 0.0 {
            return None;
        }
        if !start.x.is_finite() || !start.y.is_finite() || !start.z.is_finite() {
            return None;
        }
        let direction = direction.normalized()?;
        let reach = max_distance.min(MAX_RAY_TRACE_DISTANCE);
        let from = [start.x, start.y, start.z];
        let to = [
            start.x + direction.x * reach,
            start.y + direction.y * reach,
            start.z + direction.z * reach,
        ];
        let outcome = self
            .level
            .clip(
                &*self.host,
                from,
                to,
                ClipBlock::Outline,
                ClipFluid::None,
                CollisionContext::Empty,
            )
            .ok()?;
        let mod_api::ClipOutcome::Hit(hit) = outcome else {
            return None;
        };
        if hit.miss {
            return None;
        }
        let pos = BlockPos::new(hit.block[0], hit.block[1], hit.block[2]);
        let face = if hit.inside {
            BlockFace::Self_
        } else {
            mod_face_to_sdk(hit.face)
        };
        Some(RayTraceHit::block(
            pos,
            Location::at(
                self.id.clone(),
                hit.location[0],
                hit.location[1],
                hit.location[2],
            ),
            face,
            self.get_block(pos),
        ))
    }

    fn with_block_entity(
        &mut self,
        pos: BlockPos,
        f: &mut dyn FnMut(&mut PersistentDataContainer),
    ) -> bool {
        let Some(entity) = self.host.block_entity(self.level, [pos.x, pos.y, pos.z]) else {
            return false;
        };
        let Some(data) = entity.data(&*self.host) else {
            return false;
        };
        let mut root = Tag::Compound(data);
        let mut pdc = pdc_from_tag(&root);
        let before = pdc.clone();
        f(&mut pdc);
        if pdc == before {
            return true;
        }
        write_pdc_into(&mut root, &pdc);
        let Tag::Compound(data) = root else {
            return false;
        };
        entity.replace_data(&mut *self.host, data).unwrap_or(false)
    }

    fn with_entity(&mut self, id: EntityId, f: &mut dyn FnMut(&mut dyn Entity)) -> bool {
        let Ok(raw) = u32::try_from(id.as_u64()) else {
            return false;
        };
        let Some(entity) = self.host.entity(raw) else {
            return false;
        };
        let mut view = EntityView::new(&mut *self.host, entity);
        f(&mut view);
        true
    }

    fn with_player_entity(&mut self, player: PlayerId, f: &mut dyn FnMut(&mut dyn Entity)) -> bool {
        let Some(player) = self.host.player(player.as_u128()) else {
            return false;
        };
        let Some(body) = player.body(&*self.host) else {
            return false;
        };
        let mut view = EntityView::new(&mut *self.host, body.entity());
        f(&mut view);
        true
    }

    fn with_living_entity(
        &mut self,
        id: EntityId,
        f: &mut dyn FnMut(&mut dyn LivingEntity),
    ) -> bool {
        let Ok(raw) = u32::try_from(id.as_u64()) else {
            return false;
        };
        let Some(entity) = self.host.entity(raw) else {
            return false;
        };
        let mut view = EntityView::new(&mut *self.host, entity);
        f(&mut view);
        true
    }

    fn remove_entity(&mut self, id: EntityId) -> bool {
        let Ok(raw) = u32::try_from(id.as_u64()) else {
            return false;
        };
        let Some(entity) = self.host.entity(raw) else {
            return false;
        };
        entity.remove(&mut *self.host, RemovalReason::Discarded)
    }
}

pub(crate) fn with_container_at(
    host: &mut dyn ServerHost,
    level: LevelRef,
    pos: BlockPos,
    f: &mut dyn FnMut(&mut Inventory),
) -> bool {
    let at = BlockSide {
        level,
        pos: [pos.x, pos.y, pos.z],
        side: None,
    };
    let Some(size) = mod_api::backend_of(&*host).and_then(|backend| backend.container_size(at))
    else {
        return false;
    };
    let mut inventory = Inventory::new(inventory_kind_for_size(size));
    let slot_count = size.min(inventory.size());
    if let Some(backend) = mod_api::backend_of(&*host) {
        for slot in 0..slot_count {
            let mut loaded = None;
            backend.lend_container_stack(at, slot, &mut |view| {
                loaded = mod_stack_view_to_sdk(&*host, &view);
            });
            let _ = inventory.set(slot, loaded);
        }
    }

    let before = inventory.get_contents();
    f(&mut inventory);
    let after = inventory.get_contents();
    if before == after {
        return true;
    }

    let mut writes: Vec<Option<Option<ModItemStack>>> = Vec::with_capacity(slot_count);
    for slot in 0..slot_count {
        if before[slot] == after[slot] {
            writes.push(None);
        } else if let Some(stack) = &after[slot] {
            match sdk_stack_to_mod(&*host, stack) {
                Ok(native) => writes.push(Some(Some(native))),
                Err(_) => writes.push(None),
            }
        } else {
            writes.push(Some(None));
        }
    }

    host.transaction::<(), SdkError>(|host, tx| {
        let Some(backend) = mod_api::backend_mut_of(host) else {
            return Err(SdkError::Unsupported(
                "container backend is unavailable".to_owned(),
            ));
        };
        for slot in 0..slot_count {
            let Some(write) = &writes[slot] else {
                continue;
            };
            if let Some(old) = &before[slot] {
                let extracted = backend
                    .container_extract(at, slot, u32::from(old.amount), tx)
                    .ok_or_else(|| {
                        SdkError::PluginError(format!("container slot {slot} extraction failed"))
                    })?;
                if extracted.count() != u32::from(old.amount) {
                    return Err(SdkError::PluginError(format!(
                        "container slot {slot} extracted a different amount"
                    )));
                }
            }
            if let Some(stack) = write {
                let resource = ItemResource::of(stack);
                let rest = backend
                    .container_insert(at, slot, &resource, stack.count(), None, tx)
                    .map_err(|error| stack_write_error("container insert", error))?;
                if rest.is_some() {
                    return Err(SdkError::PluginError(format!(
                        "container slot {slot} insert did not fit"
                    )));
                }
            }
        }
        Ok(())
    })
    .is_ok()
}

impl ContainerWorld for WorldView<'_> {
    fn with_container(&mut self, pos: BlockPos, f: &mut dyn FnMut(&mut Inventory)) -> bool {
        with_container_at(&mut *self.host, self.level, pos, f)
    }
}

fn sdk_stack_to_mod(host: &dyn Host, item: &ItemStack) -> SdkResult<ModItemStack> {
    if item.amount == 0 {
        return Err(SdkError::InvalidArgument("item stack is empty".to_owned()));
    }
    let raw = item.material.to_string();
    let identifier = Identifier::parse(&raw)
        .map_err(|_| SdkError::InvalidArgument(format!("invalid item id: {raw}")))?;
    let key = host
        .item_key(&identifier)
        .ok_or_else(|| SdkError::InvalidArgument(format!("unknown item: {raw}")))?;
    let mut stack = ModItemStack::new(key, u32::from(item.amount)).ok_or_else(|| {
        SdkError::InvalidArgument(format!("invalid item stack count: {}", item.amount))
    })?;
    if let Some(damage) = item.components.damage {
        stack.set_damage(damage);
    }
    if !item.raw_components.is_empty() {
        let patch = nbt_compound_to_mod(&item.raw_components);
        stack.set_components(patch).map_err(|error| {
            SdkError::InvalidArgument(format!("invalid item components: {error:?}"))
        })?;
    }
    Ok(stack)
}

fn sdk_entity_kind(host: &dyn Host, entity: mod_api::EntityRef) -> Option<NamespacedKey> {
    let kind = entity.kind(host)?;
    let name = kind.id(host)?;
    NamespacedKey::parse(name.as_str()).ok()
}

fn entity_has_kind(host: &dyn Host, entity: mod_api::EntityRef, expected: &str) -> bool {
    entity
        .kind(host)
        .and_then(|kind| kind.id(host))
        .is_some_and(|name| name.as_str() == expected)
}

fn level_write_error(operation: &str, error: LevelWriteError) -> SdkError {
    match error {
        LevelWriteError::Stale => {
            SdkError::Unsupported(format!("{operation}: level handle is stale"))
        }
        LevelWriteError::Unavailable => {
            SdkError::Unsupported(format!("{operation} is unavailable"))
        }
        LevelWriteError::InvalidState(state) => {
            SdkError::InvalidArgument(format!("{operation}: invalid block state: {state}"))
        }
        LevelWriteError::InvalidStack(stack) => {
            SdkError::InvalidArgument(format!("{operation}: invalid item stack: {stack:?}"))
        }
        LevelWriteError::InvalidDispenser => {
            SdkError::Unsupported(format!("{operation}: invalid dispenser"))
        }
        LevelWriteError::Unsettled => {
            SdkError::Unsupported(format!("{operation}: level state is unsettled"))
        }
        _ => SdkError::Unsupported(format!("{operation} failed: {error:?}")),
    }
}

fn stack_write_error(operation: &str, error: StackWriteError) -> SdkError {
    match error {
        StackWriteError::Unavailable => {
            SdkError::Unsupported(format!("{operation} is unavailable"))
        }
        StackWriteError::UnknownItem => {
            SdkError::InvalidArgument(format!("{operation}: unknown item"))
        }
        StackWriteError::CountExceeded { maximum } => {
            SdkError::InvalidArgument(format!("{operation}: stack count exceeds {maximum}"))
        }
        StackWriteError::EmptyEngineStack => {
            SdkError::PluginError(format!("{operation}: engine returned an empty stack"))
        }
        other => SdkError::InvalidArgument(format!("{operation}: invalid item stack: {other:?}")),
    }
}

fn explode_error(error: ExplodeError) -> SdkError {
    match error {
        ExplodeError::InvalidBlast => {
            SdkError::InvalidArgument("invalid explosion parameters".to_owned())
        }
        ExplodeError::UnknownDamageType
        | ExplodeError::UnknownBlockTag
        | ExplodeError::InvalidParticle
        | ExplodeError::UnknownSound => {
            SdkError::InvalidArgument(format!("invalid explosion settings: {error:?}"))
        }
        ExplodeError::Unavailable => SdkError::Unsupported("explosion is unavailable".to_owned()),
        _ => SdkError::Unsupported(format!("explosion failed: {error:?}")),
    }
}

fn mod_face_to_sdk(face: ModBlockFace) -> BlockFace {
    match face {
        ModBlockFace::Down => BlockFace::Down,
        ModBlockFace::Up => BlockFace::Up,
        ModBlockFace::North => BlockFace::North,
        ModBlockFace::South => BlockFace::South,
        ModBlockFace::West => BlockFace::West,
        ModBlockFace::East => BlockFace::East,
        _ => BlockFace::Self_,
    }
}

fn entered_face(direction: Vec3) -> BlockFace {
    let ax = direction.x.abs();
    let ay = direction.y.abs();
    let az = direction.z.abs();
    if ax >= ay && ax >= az {
        if direction.x > 0.0 {
            BlockFace::West
        } else {
            BlockFace::East
        }
    } else if ay >= az {
        if direction.y > 0.0 {
            BlockFace::Down
        } else {
            BlockFace::Up
        }
    } else if direction.z > 0.0 {
        BlockFace::North
    } else {
        BlockFace::South
    }
}

fn pdc_from_tag(tag: &Tag) -> PersistentDataContainer {
    let Some(Tag::Compound(components)) = tag.get("components") else {
        return PersistentDataContainer::new();
    };
    let Some(Tag::Compound(data)) = components.get(&JavaString::from("minecraft:custom_data"))
    else {
        return PersistentDataContainer::new();
    };
    pdc_from_compound(data)
}

fn pdc_from_compound(compound: &Compound) -> PersistentDataContainer {
    let mut pdc = PersistentDataContainer::new();
    for (key, value) in compound {
        let Ok(key) = NamespacedKey::parse(&key.to_string_lossy()) else {
            continue;
        };
        if let Some(value) = pdc_value(value) {
            pdc.set(key, value);
        }
    }
    pdc
}

fn pdc_value(tag: &Tag) -> Option<PdcValue> {
    Some(match tag {
        Tag::Byte(value) => PdcValue::Byte(*value),
        Tag::Short(value) => PdcValue::Short(*value),
        Tag::Int(value) => PdcValue::Int(*value),
        Tag::Long(value) => PdcValue::Long(*value),
        Tag::Float(value) => PdcValue::Float(f32::from_bits(*value)),
        Tag::Double(value) => PdcValue::Double(f64::from_bits(*value)),
        Tag::String(value) => PdcValue::String(value.to_string_lossy()),
        Tag::ByteArray(value) => {
            PdcValue::ByteArray(value.iter().map(|byte| *byte as i8).collect())
        }
        Tag::IntArray(value) => PdcValue::IntArray(value.clone()),
        Tag::LongArray(value) => PdcValue::LongArray(value.clone()),
        Tag::Compound(value) => PdcValue::Container(pdc_from_compound(value)),
        _ => return None,
    })
}

fn tag_from_pdc(value: &PdcValue) -> Option<Tag> {
    Some(match value {
        PdcValue::Byte(value) => Tag::Byte(*value),
        PdcValue::Short(value) => Tag::Short(*value),
        PdcValue::Int(value) => Tag::Int(*value),
        PdcValue::Long(value) => Tag::Long(*value),
        PdcValue::Float(value) => Tag::Float(value.to_bits()),
        PdcValue::Double(value) => Tag::Double(value.to_bits()),
        PdcValue::String(value) => Tag::String(value.as_str().into()),
        PdcValue::ByteArray(value) => {
            Tag::ByteArray(value.iter().map(|byte| *byte as u8).collect())
        }
        PdcValue::IntArray(value) => Tag::IntArray(value.clone()),
        PdcValue::LongArray(value) => Tag::LongArray(value.clone()),
        PdcValue::Container(container) => {
            let mut compound = Compound::new();
            for key in container.keys() {
                let Some(value) = container.get(key) else {
                    continue;
                };
                let Some(tag) = tag_from_pdc(value) else {
                    continue;
                };
                compound.insert(JavaString::from(key.to_string().as_str()), tag);
            }
            Tag::Compound(compound)
        }
        _ => return None,
    })
}

fn write_pdc_into(tag: &mut Tag, pdc: &PersistentDataContainer) {
    let Tag::Compound(root) = tag else {
        return;
    };
    let mut components = match root.remove(&JavaString::from("components")) {
        Some(Tag::Compound(components)) => components,
        _ => Compound::new(),
    };
    if pdc.is_empty() {
        components.remove(&JavaString::from("minecraft:custom_data"));
    } else {
        let mut data = Compound::new();
        for key in pdc.keys() {
            let Some(value) = pdc.get(key) else {
                continue;
            };
            let Some(tag) = tag_from_pdc(value) else {
                continue;
            };
            data.insert(JavaString::from(key.to_string().as_str()), tag);
        }
        components.insert(
            JavaString::from("minecraft:custom_data"),
            Tag::Compound(data),
        );
    }
    if components.is_empty() {
        root.remove(&JavaString::from("components"));
    } else {
        root.insert(JavaString::from("components"), Tag::Compound(components));
    }
}

fn inventory_kind_for_size(size: usize) -> InventoryKind {
    match size {
        1 => InventoryKind::Beacon,
        2 => InventoryKind::Enchanting,
        3 => InventoryKind::Furnace,
        4 => InventoryKind::Loom,
        5 => InventoryKind::Hopper,
        9 => InventoryKind::Dispenser,
        27 => InventoryKind::ShulkerBox,
        _ => InventoryKind::Custom {
            size: u16::try_from(size).unwrap_or(u16::MAX),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::ops::ControlFlow;

    use mod_api::{DimensionKey, GameRuleValue as ModRuleValue, LevelRef, WorldEpoch};

    use super::*;
    use crate::views::format_block_state;
    use crate::views::test_support::TestHost;
    use sunrise_plugin_sdk::item::MaterialId;

    #[test]
    fn world_view_reads_level_state_and_reports_custom_border() {
        let level = LevelRef::new(WorldEpoch::new(1), DimensionKey::OVERWORLD);
        let mut host = TestHost {
            game_time: 5_678,
            day_time: 1_234,
            difficulty: "hard",
            rule: Some(ModRuleValue::Bool(true)),
            ..TestHost::default()
        };
        let mut world = WorldView::new(&mut host, level);

        assert_eq!(world.id().as_str(), "minecraft:overworld");
        assert_eq!(world.environment(), Environment::Normal);
        assert_eq!(world.time(), 1_234);
        assert_eq!(world.full_time(), 5_678);
        assert_eq!(world.difficulty(), Difficulty::Hard);
        assert_eq!(
            world.game_rule("doDaylightCycle"),
            Some(GameRuleValue::Bool(true))
        );
        assert_eq!(world.world_border().size(), 59_999_968.0);
        assert!(
            world
                .set_game_rule("doDaylightCycle", GameRuleValue::Bool(false))
                .is_err()
        );
    }

    #[test]
    fn block_state_text_round_trips() {
        let raw = "minecraft:oak_stairs[facing=east,half=bottom]";
        let state = parse_block_state(raw);
        assert_eq!(state.material, MaterialId::vanilla("oak_stairs"));
        assert_eq!(
            state.properties.get("facing").map(String::as_str),
            Some("east")
        );
        assert_eq!(
            format_block_state(&state),
            "minecraft:oak_stairs[facing=east,half=bottom]"
        );
        let plain = format_block_state(&parse_block_state("minecraft:stone"));
        assert_eq!(plain, "minecraft:stone");
    }

    #[test]
    fn control_flow_marker_typing_compiles() {
        let flow: ControlFlow<()> = ControlFlow::Continue(());
        assert_eq!(flow, ControlFlow::Continue(()));
    }
}
