//! SDK `World` view over a scoped bridge host borrow.

use std::ops::ControlFlow;

use mod_api::{BlockUpdateFlags, Heightmap, LevelRef, RemovalReason, ServerHost};
use sunrise_plugin_sdk::entity::{Entity, EntityId, LivingEntity};
use sunrise_plugin_sdk::environment::{
    Difficulty, Environment, GameRuleValue, WeatherState, WorldBorder,
};
use sunrise_plugin_sdk::error::{SdkError, SdkResult};
use sunrise_plugin_sdk::identity::{PlayerId, WorldId};
use sunrise_plugin_sdk::pdc::{NamespacedKey, PersistentDataContainer};
use sunrise_plugin_sdk::spatial::{BlockPos, ChunkPos, Location, Vec3};
use sunrise_plugin_sdk::world::{BlockState, EntitySnapshot, RayTraceHit, World};
use sunrise_plugin_sdk::world_services::BoundingBox;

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
