//! World, player, and entity proxy views plus shutdown bridge hooks.

use std::collections::BTreeMap;
use std::ops::ControlFlow;

use mod_api::{
    BlockState as ModBlockState, BlockUpdateFlags, EntityRef as ModEntityRef,
    GameMode as ModGameMode, GameRuleValue as ModGameRuleValue, Heightmap, Host, LevelRef,
    LivingRef, PlayerAbilities as ModPlayerAbilities, PlayerRef as ModPlayerRef, RemovalReason,
    ServerHost, Text,
};
use sunrise_plugin_sdk::admin::ResourcePackRequest;
use sunrise_plugin_sdk::attribute::{Attribute, AttributeInstance};
use sunrise_plugin_sdk::component::Component;
use sunrise_plugin_sdk::entity::{Entity, EntityId, EntityUuid, LivingEntity};
use sunrise_plugin_sdk::environment::{
    Difficulty, Environment, GameRuleValue, WeatherState, WorldBorder,
};
use sunrise_plugin_sdk::error::{SdkError, SdkResult};
use sunrise_plugin_sdk::feedback::Title;
use sunrise_plugin_sdk::identity::{InventoryId, PlayerId, PlayerRef as SdkPlayerRef, WorldId};
use sunrise_plugin_sdk::inventory::{Inventory, InventoryKind, InventoryView};
use sunrise_plugin_sdk::item::MaterialId;
use sunrise_plugin_sdk::pdc::{NamespacedKey, PersistentDataContainer};
use sunrise_plugin_sdk::player::Player;
use sunrise_plugin_sdk::potion::{PotionEffect, PotionEffectType};
use sunrise_plugin_sdk::spatial::{BlockPos, ChunkPos, Location, Vec3};
use sunrise_plugin_sdk::world::{BlockState, EntitySnapshot, RayTraceHit, World};
use sunrise_plugin_sdk::world_services::{BoundingBox, GameMode};

use crate::ActiveBridgeContext;

pub fn on_server_stopping(
    ctx: &mut ActiveBridgeContext<'_>,
    event: &mut mod_api::ServerStoppingEvent,
) {
    crate::events::on_server_stopping(ctx, event);
}

fn world_id_for(dimension: &str) -> WorldId {
    WorldId::new(dimension).unwrap_or_else(|_| {
        WorldId::new("minecraft:overworld").expect("fallback world id is always valid")
    })
}

fn parse_block_state(raw: &str) -> BlockState {
    let (base, raw_properties) = match raw.split_once('[') {
        Some((base, rest)) => (base, rest.strip_suffix(']').unwrap_or(rest)),
        None => (raw, ""),
    };
    let material = MaterialId::parse(base.trim()).unwrap_or(MaterialId::AIR);
    let mut properties = BTreeMap::new();
    if !raw_properties.is_empty() {
        for entry in raw_properties.split(',') {
            if let Some((key, value)) = entry.split_once('=') {
                properties.insert(key.trim().to_owned(), value.trim().to_owned());
            }
        }
    }
    BlockState {
        material,
        properties,
    }
}

fn format_block_state(state: &BlockState) -> String {
    let mut out = state.material.to_string();
    if !state.properties.is_empty() {
        out.push('[');
        for (index, (key, value)) in state.properties.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            out.push_str(key);
            out.push('=');
            out.push_str(value);
        }
        out.push(']');
    }
    out
}

fn mod_block_state_to_sdk(host: &dyn Host, state: ModBlockState) -> BlockState {
    host.block_state_string(state)
        .map(|raw| parse_block_state(&raw))
        .unwrap_or_else(|| parse_block_state("minecraft:air"))
}

fn sdk_block_state_to_mod(host: &dyn Host, state: &BlockState) -> Option<ModBlockState> {
    host.block_state_id(&format_block_state(state))
}

fn mod_rule_to_sdk(value: ModGameRuleValue) -> GameRuleValue {
    match value {
        ModGameRuleValue::Bool(value) => GameRuleValue::Bool(value),
        ModGameRuleValue::Int(value) => GameRuleValue::Int(value),
        _ => GameRuleValue::Int(0),
    }
}

fn sdk_rule_to_mod(value: GameRuleValue) -> ModGameRuleValue {
    match value {
        GameRuleValue::Bool(value) => ModGameRuleValue::Bool(value),
        GameRuleValue::Int(value) => ModGameRuleValue::Int(value),
        _ => ModGameRuleValue::Int(0),
    }
}

fn sdk_game_mode_to_mod(mode: GameMode) -> ModGameMode {
    match mode {
        GameMode::Survival => ModGameMode::Survival,
        GameMode::Creative => ModGameMode::Creative,
        GameMode::Adventure => ModGameMode::Adventure,
        GameMode::Spectator => ModGameMode::Spectator,
        _ => ModGameMode::Survival,
    }
}

fn mod_game_mode_to_sdk(mode: ModGameMode) -> GameMode {
    match mode {
        ModGameMode::Survival => GameMode::Survival,
        ModGameMode::Creative => GameMode::Creative,
        ModGameMode::Adventure => GameMode::Adventure,
        ModGameMode::Spectator => GameMode::Spectator,
    }
}

fn default_abilities() -> ModPlayerAbilities {
    mod_api::__private::built::PlayerAbilities {
        invulnerable: false,
        flying: false,
        may_fly: false,
        instabuild: false,
        may_build: false,
        fly_speed: 0.05,
        walk_speed: 0.1,
    }
    .into()
}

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
        let world_border = WorldBorder::new(0.0, 0.0, 59_999_968.0, 0.2, 5.0, 5, 15)
            .expect("default world border values are valid");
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
            Err(_) => Err(SdkError::Unsupported(
                "block write is unavailable".to_owned(),
            )),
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

    fn entities_in_box(&self, _bounds: &BoundingBox) -> Vec<EntitySnapshot> {
        Vec::new()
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

    fn set_difficulty(&mut self, _difficulty: Difficulty) {}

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
        let _ = (kind, location);
        Err(SdkError::Unsupported(
            "spawning entities from the bridge is not supported".to_owned(),
        ))
    }

    fn drop_item(
        &mut self,
        location: Location,
        item: sunrise_plugin_sdk::item::ItemStack,
    ) -> SdkResult<EntityId> {
        let _ = (location, item);
        Err(SdkError::Unsupported(
            "dropping items from the bridge is not supported".to_owned(),
        ))
    }

    fn create_explosion(
        &mut self,
        location: Location,
        power: f32,
        set_fire: bool,
        break_blocks: bool,
    ) -> SdkResult<()> {
        let _ = (location, power, set_fire, break_blocks);
        Err(SdkError::Unsupported(
            "explosions from the bridge are not supported".to_owned(),
        ))
    }

    fn strike_lightning(&mut self, location: Location, effect_only: bool) -> SdkResult<EntityId> {
        let _ = (location, effect_only);
        Err(SdkError::Unsupported(
            "lightning from the bridge is not supported".to_owned(),
        ))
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
        let _ = (start, direction, max_distance);
        None
    }

    fn ray_trace_blocks(
        &self,
        start: Location,
        direction: Vec3,
        max_distance: f64,
    ) -> Option<RayTraceHit> {
        let _ = (start, direction, max_distance);
        None
    }

    fn with_block_entity(
        &mut self,
        pos: BlockPos,
        f: &mut dyn FnMut(&mut PersistentDataContainer),
    ) -> bool {
        let _ = (pos, f);
        false
    }

    fn with_entity(&mut self, id: EntityId, f: &mut dyn FnMut(&mut dyn Entity)) -> bool {
        let Some(entity) = self.host.entity(id.as_u64().min(u32::MAX as u64) as u32) else {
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
        let mut view = EntityView::new(&mut *self.host, player.entity());
        f(&mut view);
        true
    }

    fn with_living_entity(
        &mut self,
        id: EntityId,
        f: &mut dyn FnMut(&mut dyn LivingEntity),
    ) -> bool {
        let Some(entity) = self.host.entity(id.as_u64().min(u32::MAX as u64) as u32) else {
            return false;
        };
        let mut view = EntityView::new(&mut *self.host, entity);
        f(&mut view);
        true
    }

    fn remove_entity(&mut self, id: EntityId) -> bool {
        let Some(entity) = self.host.entity(id.as_u64().min(u32::MAX as u64) as u32) else {
            return false;
        };
        entity.remove(&mut *self.host, RemovalReason::Discarded)
    }
}

/// SDK `Entity`/`LivingEntity` view over a scoped bridge host borrow and a live entity handle.
pub struct EntityView<'a> {
    host: &'a mut dyn ServerHost,
    entity: ModEntityRef,
    kind: NamespacedKey,
    custom_name: Option<Component>,
    pdc: PersistentDataContainer,
}

impl<'a> EntityView<'a> {
    pub fn new(host: &'a mut dyn ServerHost, entity: ModEntityRef) -> Self {
        Self {
            host,
            entity,
            kind: NamespacedKey::minecraft_static("unknown"),
            custom_name: None,
            pdc: PersistentDataContainer::new(),
        }
    }

    fn host_ref(&self) -> &dyn Host {
        &*self.host
    }
}

impl Entity for EntityView<'_> {
    fn entity_id(&self) -> EntityId {
        EntityId::new(u64::from(self.entity.id()))
    }

    fn entity_uuid(&self) -> EntityUuid {
        EntityUuid::new(u128::from(self.entity.id()))
    }

    fn kind(&self) -> &NamespacedKey {
        &self.kind
    }

    fn location(&self) -> Location {
        let host = self.host_ref();
        let world = world_id_for(
            self.entity
                .level(host)
                .map(|level| level.dimension_id())
                .unwrap_or("minecraft:overworld"),
        );
        let [x, y, z] = self.entity.position(host).unwrap_or([0.0; 3]);
        let [yaw, pitch] = self.entity.rotation(host).unwrap_or([0.0; 2]);
        Location::new(world, x, y, z, yaw, pitch)
    }

    fn velocity(&self) -> Vec3 {
        self.entity
            .delta_movement(self.host_ref())
            .map(|[x, y, z]| Vec3::new(x, y, z))
            .unwrap_or_default()
    }

    fn set_velocity(&mut self, velocity: Vec3) -> SdkResult<()> {
        self.entity
            .set_delta_movement(&mut *self.host, [velocity.x, velocity.y, velocity.z])
            .map_err(|_| SdkError::Unsupported("entity velocity write was refused".to_owned()))
    }

    fn teleport(&mut self, dest: Location) -> SdkResult<()> {
        if self.entity.teleport_to(
            &mut *self.host,
            [dest.x, dest.y, dest.z],
            Some([dest.yaw, dest.pitch]),
        ) {
            Ok(())
        } else {
            Err(SdkError::Unsupported(
                "entity teleport was refused".to_owned(),
            ))
        }
    }

    fn is_dead(&self) -> bool {
        !self.entity.is_alive(self.host_ref()).unwrap_or(true)
    }

    fn remove(&mut self) {
        let _ = self
            .entity
            .remove(&mut *self.host, RemovalReason::Discarded);
    }

    fn is_on_ground(&self) -> bool {
        self.entity.on_ground(self.host_ref()).unwrap_or(false)
    }

    fn fire_ticks(&self) -> i32 {
        self.entity.fire_ticks(self.host_ref()).unwrap_or(0)
    }

    fn freeze_ticks(&self) -> i32 {
        self.entity.ticks_frozen(self.host_ref()).unwrap_or(0)
    }

    fn custom_name(&self) -> Option<&Component> {
        self.custom_name.as_ref()
    }

    fn pdc(&self) -> &PersistentDataContainer {
        &self.pdc
    }

    fn pdc_mut(&mut self) -> &mut PersistentDataContainer {
        &mut self.pdc
    }

    fn is_glowing(&self) -> bool {
        self.entity.glowing(self.host_ref()).unwrap_or(false)
    }

    fn set_glowing(&mut self, glowing: bool) {
        let _ = self.entity.set_glowing(&mut *self.host, glowing);
    }

    fn is_invulnerable(&self) -> bool {
        self.entity
            .permanently_invulnerable(self.host_ref())
            .unwrap_or(false)
    }

    fn set_invulnerable(&mut self, invulnerable: bool) {
        let _ = self.entity.set_invulnerable(&mut *self.host, invulnerable);
    }

    fn is_silent(&self) -> bool {
        self.entity.is_silent(self.host_ref()).unwrap_or(false)
    }

    fn set_silent(&mut self, silent: bool) {
        let _ = self.entity.set_silent(&mut *self.host, silent);
    }

    fn has_gravity(&self) -> bool {
        !self.entity.no_gravity(self.host_ref()).unwrap_or(false)
    }

    fn set_gravity(&mut self, gravity: bool) {
        let _ = self.entity.set_no_gravity(&mut *self.host, !gravity);
    }

    fn is_custom_name_visible(&self) -> bool {
        self.entity
            .custom_name_visible(self.host_ref())
            .unwrap_or(false)
    }

    fn set_custom_name_visible(&mut self, visible: bool) {
        let _ = self
            .entity
            .set_custom_name_visible(&mut *self.host, visible);
    }
}

impl LivingEntity for EntityView<'_> {
    fn health(&self) -> f64 {
        let host = self.host_ref();
        host.living(self.entity)
            .and_then(|living| living.health(host))
            .map(f64::from)
            .unwrap_or(0.0)
    }

    fn max_health(&self) -> f64 {
        let host = self.host_ref();
        host.living(self.entity)
            .and_then(|living| living.max_health(host))
            .map(f64::from)
            .unwrap_or(0.0)
    }

    fn damage(&mut self, amount: f64) -> SdkResult<()> {
        let _ = amount;
        Err(SdkError::Unsupported(
            "direct damage from the bridge is not supported".to_owned(),
        ))
    }

    fn ai_enabled(&self) -> bool {
        let host = self.host_ref();
        host.mob(self.entity)
            .and_then(|mob| mob.no_ai(host))
            .map(|no_ai| !no_ai)
            .unwrap_or(false)
    }

    fn set_ai_enabled(&mut self, enabled: bool) {
        let Some(mob) = self.host_ref().mob(self.entity) else {
            return;
        };
        let _ = mob.set_no_ai(&mut *self.host, !enabled);
    }
}

/// SDK `Player` view over a scoped bridge host borrow and a live player handle.
pub struct PlayerView<'a> {
    host: &'a mut dyn ServerHost,
    player: ModPlayerRef,
    inventory: Inventory,
    ender_chest: Inventory,
    pdc: PersistentDataContainer,
    tab_header: Option<Component>,
    tab_footer: Option<Component>,
    list_name: Option<Component>,
    potion_effects: Vec<PotionEffect>,
}

impl<'a> PlayerView<'a> {
    pub fn new(host: &'a mut dyn ServerHost, player: ModPlayerRef) -> Self {
        Self {
            host,
            player,
            inventory: Inventory::new(InventoryKind::Player),
            ender_chest: Inventory::new(InventoryKind::EnderChest),
            pdc: PersistentDataContainer::new(),
            tab_header: None,
            tab_footer: None,
            list_name: None,
            potion_effects: Vec::new(),
        }
    }

    fn host_ref(&self) -> &dyn Host {
        &*self.host
    }

    fn current_abilities(&self) -> ModPlayerAbilities {
        self.player
            .abilities(self.host_ref())
            .unwrap_or_else(default_abilities)
    }

    fn update_abilities(&mut self, update: impl FnOnce(&mut ModPlayerAbilities)) {
        let mut abilities = self
            .player
            .abilities(&*self.host)
            .unwrap_or_else(default_abilities);
        update(&mut abilities);
        let _ = self.player.set_abilities(&mut *self.host, abilities);
    }

    fn living(&self) -> Option<LivingRef> {
        self.host_ref().living(self.player.entity())
    }
}

impl Player for PlayerView<'_> {
    fn id(&self) -> PlayerId {
        PlayerId::new(self.player.uuid())
    }

    fn name(&self) -> &str {
        self.player.name(self.host_ref()).unwrap_or("")
    }

    fn player_ref(&self) -> SdkPlayerRef {
        let name = self.player.name(self.host_ref()).unwrap_or("").to_owned();
        SdkPlayerRef::new(PlayerId::new(self.player.uuid()), name)
    }

    fn location(&self) -> Location {
        let host = self.host_ref();
        let world = world_id_for(
            self.player
                .level(host)
                .map(|level| level.dimension_id())
                .unwrap_or("minecraft:overworld"),
        );
        let entity = self.player.entity();
        let [x, y, z] = entity.position(host).unwrap_or([0.0; 3]);
        let [yaw, pitch] = entity.rotation(host).unwrap_or([0.0; 2]);
        Location::new(world, x, y, z, yaw, pitch)
    }

    fn teleport(&mut self, dest: Location) -> SdkResult<()> {
        if self.player.entity().teleport_to(
            &mut *self.host,
            [dest.x, dest.y, dest.z],
            Some([dest.yaw, dest.pitch]),
        ) {
            Ok(())
        } else {
            Err(SdkError::Unsupported(
                "player teleport was refused".to_owned(),
            ))
        }
    }

    fn game_mode(&self) -> GameMode {
        self.player
            .game_mode(self.host_ref())
            .map(mod_game_mode_to_sdk)
            .unwrap_or(GameMode::Survival)
    }

    fn set_game_mode(&mut self, mode: GameMode) {
        let _ = self
            .player
            .set_game_mode(&mut *self.host, sdk_game_mode_to_mod(mode));
    }

    fn health(&self) -> f64 {
        let host = self.host_ref();
        host.living(self.player.entity())
            .and_then(|living| living.health(host))
            .map(f64::from)
            .unwrap_or(0.0)
    }

    fn set_health(&mut self, health: f64) -> SdkResult<()> {
        if !health.is_finite() {
            return Err(SdkError::InvalidArgument(
                "health must be finite".to_owned(),
            ));
        }
        let living = self.host_ref().living(self.player.entity());
        let applied = living
            .map(|living| living.set_health(&mut *self.host, health as f32))
            .unwrap_or(false);
        if applied {
            Ok(())
        } else {
            Err(SdkError::Unsupported("health write was refused".to_owned()))
        }
    }

    fn food_level(&self) -> u8 {
        self.player
            .food(self.host_ref())
            .map(|food| food.level.clamp(0, 20) as u8)
            .unwrap_or(0)
    }

    fn set_food_level(&mut self, level: u8) {
        let _ = self
            .player
            .set_food_level(&mut *self.host, i32::from(level.min(20)));
    }

    fn inventory(&self) -> &Inventory {
        &self.inventory
    }

    fn inventory_mut(&mut self) -> &mut Inventory {
        &mut self.inventory
    }

    fn send_component(&mut self, msg: &Component) {
        let text = Text::literal(msg.to_plain_text());
        let _ = self.player.tell(&mut *self.host, text);
    }

    fn kick(&mut self, reason: &Component) {
        let text = Text::literal(reason.to_plain_text());
        let _ = self.player.disconnect(&mut *self.host, text);
    }

    fn is_online(&self) -> bool {
        self.player.level(self.host_ref()).is_some()
    }

    fn exp_level(&self) -> u32 {
        self.player
            .experience(self.host_ref())
            .map(|experience| experience.level.max(0) as u32)
            .unwrap_or(0)
    }

    fn set_exp_level(&mut self, level: u32) {
        let _ = self
            .player
            .set_experience_levels(&mut *self.host, level.min(i32::MAX as u32) as i32);
    }

    fn exp_progress(&self) -> f32 {
        self.player
            .experience(self.host_ref())
            .map(|experience| experience.progress)
            .unwrap_or(0.0)
    }

    fn set_exp_progress(&mut self, progress: f32) -> SdkResult<()> {
        if !progress.is_finite() || !(0.0..=1.0).contains(&progress) {
            return Err(SdkError::InvalidProgress(format!("{progress}")));
        }
        if let Some(needed) = self.player.xp_needed_for_next_level(self.host_ref()) {
            if needed > 0 {
                let points = (progress * needed as f32).round() as i32;
                let _ = self.player.set_experience_points(&mut *self.host, points);
            }
        }
        Ok(())
    }

    fn total_experience(&self) -> u32 {
        self.player
            .experience(self.host_ref())
            .map(|experience| experience.total.max(0) as u32)
            .unwrap_or(0)
    }

    fn set_total_experience(&mut self, total: u32) {
        let _ = self
            .player
            .set_total_experience(&mut *self.host, total.min(i32::MAX as u32) as i32);
    }

    fn get_cooldown(&self, material: &MaterialId) -> u32 {
        let group = material.to_string();
        self.player
            .item_cooldowns(self.host_ref())
            .and_then(|cooldowns| cooldowns.into_iter().find(|entry| entry.group == group))
            .map(|entry| entry.ticks_left.max(0) as u32)
            .unwrap_or(0)
    }

    fn set_cooldown(&mut self, material: MaterialId, ticks: u32) {
        let group = material.to_string();
        let _ = self.player.set_item_cooldown(
            &mut *self.host,
            &group,
            ticks.min(i32::MAX as u32) as i32,
        );
    }

    fn has_cooldown(&self, material: &MaterialId) -> bool {
        self.get_cooldown(material) > 0
    }

    fn allow_flight(&self) -> bool {
        self.current_abilities().may_fly
    }

    fn set_allow_flight(&mut self, allow: bool) {
        self.update_abilities(|abilities| abilities.may_fly = allow);
    }

    fn is_flying(&self) -> bool {
        self.current_abilities().flying
    }

    fn set_flying(&mut self, flying: bool) {
        self.update_abilities(|abilities| abilities.flying = flying);
    }

    fn fly_speed(&self) -> f32 {
        self.current_abilities().fly_speed
    }

    fn set_fly_speed(&mut self, speed: f32) -> SdkResult<()> {
        if !speed.is_finite() || speed < 0.0 {
            return Err(SdkError::InvalidArgument(
                "fly speed must be finite and non-negative".to_owned(),
            ));
        }
        self.update_abilities(|abilities| abilities.fly_speed = speed);
        Ok(())
    }

    fn walk_speed(&self) -> f32 {
        self.current_abilities().walk_speed
    }

    fn set_walk_speed(&mut self, speed: f32) -> SdkResult<()> {
        if !speed.is_finite() || speed < 0.0 {
            return Err(SdkError::InvalidArgument(
                "walk speed must be finite and non-negative".to_owned(),
            ));
        }
        self.update_abilities(|abilities| abilities.walk_speed = speed);
        Ok(())
    }

    fn tab_list_header(&self) -> Option<&Component> {
        self.tab_header.as_ref()
    }

    fn tab_list_footer(&self) -> Option<&Component> {
        self.tab_footer.as_ref()
    }

    fn set_tab_list_header_footer(&mut self, header: Option<Component>, footer: Option<Component>) {
        let header_text = Text::literal(
            header
                .as_ref()
                .map(Component::to_plain_text)
                .unwrap_or_default(),
        );
        let footer_text = Text::literal(
            footer
                .as_ref()
                .map(Component::to_plain_text)
                .unwrap_or_default(),
        );
        let _ = self
            .player
            .tab_list(&mut *self.host, &header_text, &footer_text);
        self.tab_header = header;
        self.tab_footer = footer;
    }

    fn player_list_name(&self) -> Option<&Component> {
        self.list_name.as_ref()
    }

    fn set_player_list_name(&mut self, name: Option<Component>) {
        let plain = name.as_ref().map(Component::to_plain_text);
        if self.player.set_nickname(&mut *self.host, plain.as_deref()) {
            self.list_name = name;
        }
    }

    fn ping_ms(&self) -> u32 {
        self.player
            .latency(self.host_ref())
            .ok()
            .map(|latency| latency.max(0) as u32)
            .unwrap_or(0)
    }

    fn locale(&self) -> &str {
        "en_us"
    }

    fn send_resource_pack(&mut self, req: ResourcePackRequest) {
        let _ = req;
    }

    fn open_inventory(&mut self, inventory: Inventory, title: Component) -> SdkResult<InventoryId> {
        let _ = (inventory, title);
        Err(SdkError::Unsupported(
            "opening inventories from the bridge is not supported".to_owned(),
        ))
    }

    fn close_inventory(&mut self) {}

    fn open_view(&self) -> Option<&InventoryView> {
        None
    }

    fn open_view_mut(&mut self) -> Option<&mut InventoryView> {
        None
    }

    fn ender_chest(&self) -> &Inventory {
        &self.ender_chest
    }

    fn ender_chest_mut(&mut self) -> &mut Inventory {
        &mut self.ender_chest
    }

    fn has_permission(&self, node: &str) -> bool {
        let _ = node;
        self.player
            .permission_level(self.host_ref())
            .map(|level| level > 0)
            .unwrap_or(false)
    }

    fn is_op(&self) -> bool {
        self.player
            .permission_level(self.host_ref())
            .map(|level| level >= 2)
            .unwrap_or(false)
    }

    fn set_op(&mut self, op: bool) {
        let _ = op;
    }

    fn pdc(&self) -> &PersistentDataContainer {
        &self.pdc
    }

    fn pdc_mut(&mut self) -> &mut PersistentDataContainer {
        &mut self.pdc
    }

    fn potion_effects(&self) -> &[PotionEffect] {
        &self.potion_effects
    }

    fn add_potion_effect(&mut self, effect: PotionEffect) {
        self.potion_effects.push(effect);
    }

    fn remove_potion_effect(&mut self, kind: &PotionEffectType) {
        let _ = kind;
    }

    fn attribute(&self, attr: Attribute) -> Option<&AttributeInstance> {
        let _ = attr;
        None
    }

    fn attribute_mut(&mut self, attr: Attribute) -> Option<&mut AttributeInstance> {
        let _ = attr;
        None
    }

    fn velocity(&self) -> Vec3 {
        self.player
            .entity()
            .delta_movement(self.host_ref())
            .map(|[x, y, z]| Vec3::new(x, y, z))
            .unwrap_or_default()
    }

    fn set_velocity(&mut self, v: Vec3) {
        let entity = self.player.entity();
        let _ = entity.set_delta_movement(&mut *self.host, [v.x, v.y, v.z]);
        let _ = entity.sync_velocity(&mut *self.host);
    }

    fn is_sneaking(&self) -> bool {
        self.player
            .entity()
            .is_crouching(self.host_ref())
            .unwrap_or(false)
    }

    fn set_sneaking(&mut self, sneaking: bool) {
        let _ = sneaking;
    }

    fn eye_location(&self) -> Location {
        let host = self.host_ref();
        let world = world_id_for(
            self.player
                .level(host)
                .map(|level| level.dimension_id())
                .unwrap_or("minecraft:overworld"),
        );
        let entity = self.player.entity();
        let [x, y, z] = entity.eye_position(host).unwrap_or([0.0; 3]);
        let [yaw, pitch] = entity.rotation(host).unwrap_or([0.0; 2]);
        Location::new(world, x, y, z, yaw, pitch)
    }

    fn is_vanished(&self) -> bool {
        self.player.hidden(self.host_ref()).ok().flatten().is_some()
    }

    fn set_vanished(&mut self, vanished: bool) {
        let _ = self
            .player
            .hide(&mut *self.host, if vanished { Some(0) } else { None });
    }

    fn ip_address(&self) -> Option<&str> {
        self.player.address(self.host_ref())
    }

    fn perform_command(&mut self, cmd: &str) -> SdkResult<bool> {
        let _ = cmd;
        Err(SdkError::Unsupported(
            "commands from the bridge are not supported".to_owned(),
        ))
    }

    fn send_action_bar(&mut self, msg: &Component) {
        let text = Text::literal(msg.to_plain_text());
        let _ = self.player.action_bar(&mut *self.host, text);
    }

    fn send_title(&mut self, title: &Title) {
        let _ = title;
    }
}

#[cfg(test)]
mod tests {
    use std::ops::ControlFlow;

    use mod_api::prelude::{
        EntitiesBackend, EntityIdentityBackend, EntityPositionBackend, LevelRulesBackend,
        LevelTimeBackend,
    };
    use mod_api::{
        Backend, BackendRef, DimensionKey, GameRuleValue as ModRuleValue, Host, LevelReadError,
        WorldEpoch,
    };

    use super::*;

    struct TestHost {
        game_time: i64,
        day_time: i64,
        difficulty: &'static str,
        rule: Option<ModRuleValue>,
        position: Option<[f64; 3]>,
        rotation: Option<[f32; 2]>,
    }

    impl Default for TestHost {
        fn default() -> Self {
            Self {
                game_time: 0,
                day_time: 0,
                difficulty: "normal",
                rule: None,
                position: None,
                rotation: None,
            }
        }
    }

    impl Host for TestHost {
        fn backend(&self) -> Option<BackendRef<'_>> {
            Some(mod_api::__private::backend_ref(self))
        }
    }
    mod_api::impl_host_areas!(TestHost);
    impl ServerHost for TestHost {}
    mod_api::impl_server_host_areas!(TestHost);
    impl Backend for TestHost {}
    mod_api::impl_backend_areas!(
        TestHost,
        except(
            entities,
            entity_identity,
            entity_position,
            level_rules,
            level_time
        )
    );

    impl LevelTimeBackend for TestHost {
        fn level_game_time(&self, _level: LevelRef) -> Option<i64> {
            Some(self.game_time)
        }

        fn level_day_time(&self, _level: LevelRef) -> Option<i64> {
            Some(self.day_time)
        }
    }

    impl LevelRulesBackend for TestHost {
        fn level_difficulty(&self, _level: LevelRef) -> Option<&'static str> {
            Some(self.difficulty)
        }

        fn level_game_rule(
            &self,
            _level: LevelRef,
            _rule: &str,
        ) -> Result<Option<ModRuleValue>, LevelReadError> {
            Ok(self.rule)
        }
    }

    impl EntityPositionBackend for TestHost {
        fn entity_position(&self, _entity: ModEntityRef) -> Option<[f64; 3]> {
            self.position
        }

        fn entity_rotation(&self, _entity: ModEntityRef) -> Option<[f32; 2]> {
            self.rotation
        }
    }

    impl EntitiesBackend for TestHost {}

    impl EntityIdentityBackend for TestHost {
        fn entity_level(&self, _entity: ModEntityRef) -> Option<LevelRef> {
            Some(LevelRef::new(WorldEpoch::new(1), DimensionKey::OVERWORLD))
        }
    }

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
    fn entity_view_reads_handle_position_and_world() {
        let entity_ref = ModEntityRef::new(WorldEpoch::new(1), 42);
        let mut host = TestHost {
            position: Some([1.5, 64.0, -3.5]),
            rotation: Some([90.0, 15.0]),
            ..TestHost::default()
        };
        let mut entity = EntityView::new(&mut host, entity_ref);

        assert_eq!(entity.entity_id(), EntityId::new(42));
        let location = entity.location();
        assert_eq!(location.world.as_str(), "minecraft:overworld");
        assert_eq!((location.x, location.y, location.z), (1.5, 64.0, -3.5));
        assert_eq!((location.yaw, location.pitch), (90.0, 15.0));

        entity.pdc_mut().set(
            NamespacedKey::minecraft_static("test"),
            sunrise_plugin_sdk::pdc::PdcValue::Int(7),
        );
        assert_eq!(
            entity
                .pdc()
                .get_i32(&NamespacedKey::minecraft_static("test")),
            Some(7)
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
