use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;
use std::sync::Arc;

use mod_api::prelude::{
    BlockStatesHost, Commands, EntitiesBackend, EntitiesHost, EntityIdentityBackend,
    EntityPositionBackend, EntityStanceBackend, LevelBlocksBackend, LevelBlocksBackendMut, Levels,
    LivingHost, Messages, PlayerExperienceBackend, PlayerExperienceBackendMut, PlayerFoodBackend,
    PlayerFoodBackendMut, PlayerInventoryBackend, PlayerMessagesBackendMut, PlayerModesBackend,
    PlayerProgressBackend, PlayerProgressBackendMut, PlayerSessionBackend, PlayerSessionBackendMut,
    PlayerWorldBackend, Players, PlayersHost, ScoreboardServerHost, ServicesServerHost,
    WorldEditBackendMut,
};
use mod_api::{
    AdvancementError, AdvancementProgress, Backend, BackendMut, BackendMutRef, BackendRef,
    BlockEdit, BlockEditError, BlockKey, BlockState, BlockUpdateFlags, CriterionProgress,
    DimensionKey, EntityId, EntityRef, FluidKey, GameMode, Host, Identifier, Incarnation,
    InventoryView, LevelRef, LevelWriteError, ObjectiveError, PlayerAbilities, PlayerBodyRef,
    PlayerExperience, PlayerFood, PlayerRecord, PlayerRef, PlayerWorldRefusal, ServerHost,
    ServerReadError, Sidebar, SoundSource, TeamError, Text, TextFormError, TransactionContext,
    TransactionScopeError, WorldEpoch,
};

fn ensure_block_keys() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        mod_api::__private::resolve_block_keys(["minecraft:air", "minecraft:stone"], |_| {
            sunrise_mod_runtime::block_definitions::BlockDefinition::new(&[&Default::default()], 0)
                .map_err(|error| format!("{error:?}"))
        })
        .expect("resolve fake block keys");
    });
}

fn block_state_named(name: &str) -> BlockState {
    let canonical = if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    };
    let key = mod_api::__private::block_key(&canonical).expect("resolved block key");
    mod_api::__private::block_state_from_ordinal(key, 0)
}

struct NativePlayer {
    uuid: u128,
    entity_id: u32,
    name: String,
    profile: mod_api::testing::GameProfileFixture,
    level: LevelRef,
    permission_level: u8,
    position: [f64; 3],
}

pub struct NativeHost {
    level: LevelRef,
    levels: HostLevels,
    messages: HostMessages,
    commands: HostCommands,
    runtime_levels: HostRuntimeLevels,
    profiles: HostProfiles,
    online: Vec<NativePlayer>,
    acting: Option<u128>,
    blocks: BTreeMap<[i32; 3], BlockState>,
    advancements: BTreeMap<(u128, String), BTreeSet<String>>,
    air: BlockState,
}

impl NativeHost {
    pub fn new() -> Self {
        ensure_block_keys();
        let level = LevelRef::new(WorldEpoch::new(1), DimensionKey::OVERWORLD);
        Self {
            level,
            levels: HostLevels { level },
            messages: HostMessages,
            commands: HostCommands {
                executed: Vec::new(),
            },
            runtime_levels: HostRuntimeLevels,
            profiles: HostProfiles,
            online: Vec::new(),
            acting: None,
            blocks: BTreeMap::new(),
            advancements: BTreeMap::new(),
            air: block_state_named("minecraft:air"),
        }
    }

    pub fn join_player(
        &mut self,
        uuid: u128,
        entity_id: u32,
        name: &str,
        permission_level: u8,
    ) -> PlayerRef {
        self.online
            .retain(|player| player.uuid != uuid && player.entity_id != entity_id);
        self.online.push(NativePlayer {
            uuid,
            entity_id,
            name: name.to_owned(),
            profile: mod_api::testing::GameProfileFixture::new(
                uuid,
                name,
                Vec::<(String, String, Option<String>)>::new(),
            ),
            level: self.level,
            permission_level,
            position: [0.0, 64.0, 0.0],
        });
        self.player_ref_for(uuid).expect("joined player resolves")
    }

    #[allow(dead_code)]
    pub fn set_acting_player(&mut self, uuid: Option<u128>) {
        self.acting = uuid;
    }

    pub fn block_state_at(&self, pos: [i32; 3]) -> BlockState {
        self.blocks.get(&pos).copied().unwrap_or(self.air)
    }

    #[allow(dead_code)]
    pub fn executed_commands(&self) -> &[String] {
        &self.commands.executed
    }

    fn find_player_by_uuid(&self, uuid: u128) -> Option<&NativePlayer> {
        self.online.iter().find(|player| player.uuid == uuid)
    }

    fn find_player_by_ref(&self, player: PlayerRef) -> Option<&NativePlayer> {
        self.find_player_by_uuid(player.uuid())
    }

    fn find_player_by_entity(&self, entity: EntityRef) -> Option<&NativePlayer> {
        self.online
            .iter()
            .find(|player| player.entity_id == entity.id().get())
    }

    fn entity_ref_for(&self, entity_id: u32) -> Option<EntityRef> {
        Some(EntityRef::new(
            self.level.epoch(),
            EntityId::new(entity_id)?,
            Incarnation::new(1)?,
        ))
    }

    fn player_ref_for(&self, uuid: u128) -> Option<PlayerRef> {
        let player = self.find_player_by_uuid(uuid)?;
        let record = PlayerRecord::new(u64::from(player.entity_id).max(1))?;
        Some(mod_api::__private::game::player_ref(
            self.level.epoch(),
            record,
            player.uuid,
        ))
    }

    pub fn player_body(&self, player: PlayerRef) -> Option<PlayerBodyRef> {
        let native = self.find_player_by_ref(player)?;
        let entity = self.entity_ref_for(native.entity_id)?;
        Some(mod_api::__private::game::player_body_ref(
            self.player_ref_for(native.uuid)?,
            entity.id(),
            entity.incarnation(),
        ))
    }
}

impl Default for NativeHost {
    fn default() -> Self {
        Self::new()
    }
}

mod_api::impl_host_areas!(NativeHost, except(block_states, entities, living, players));
mod_api::impl_server_host_areas!(NativeHost, except(scoreboard, services));

impl Host for NativeHost {
    fn backend(&self) -> Option<BackendRef<'_>> {
        Some(mod_api::__private::backend_ref(self))
    }
}

impl ServerHost for NativeHost {
    fn backend_mut(&mut self) -> Option<BackendMutRef<'_>> {
        Some(mod_api::__private::parts_installation::backend_mut_ref(
            self,
        ))
    }

    fn with_transaction_scope(
        &mut self,
        callback: &mut dyn for<'loan> FnMut(
            &'loan mut dyn ServerHost,
            &'loan TransactionContext,
        ) -> bool,
    ) -> Result<bool, TransactionScopeError> {
        let frame = mod_api::__private::TransactionFrame::new(self as *mut Self as usize, 1, 0);
        Ok(frame.lend(|tx| callback(self, tx)))
    }

    fn transaction_matches(&self, tx: Option<&TransactionContext>) -> bool {
        tx.is_none()
    }
}

impl Backend for NativeHost {}
mod_api::impl_backend_areas!(
    NativeHost,
    except(
        entity_identity,
        entities,
        entity_position,
        entity_stance,
        level_blocks,
        player_inventory,
        player_experience,
        player_food,
        player_modes,
        player_progress,
        player_session,
        player_world
    )
);
impl BackendMut for NativeHost {}
mod_api::impl_backend_mut_areas!(
    NativeHost,
    except(
        level_blocks,
        player_experience,
        player_food,
        player_messages,
        player_progress,
        player_session,
        world_edit
    )
);

impl EntitiesBackend for NativeHost {
    fn experience_orb_value(
        &self,
        _orb: mod_api::ExperienceOrbRef,
    ) -> Result<i32, mod_api::LevelReadError> {
        Err(mod_api::LevelReadError::Unavailable)
    }

    fn experience_orb_count(
        &self,
        _orb: mod_api::ExperienceOrbRef,
    ) -> Result<u32, mod_api::LevelReadError> {
        Err(mod_api::LevelReadError::Unavailable)
    }

    fn experience_orb_age(
        &self,
        _orb: mod_api::ExperienceOrbRef,
    ) -> Result<i32, mod_api::LevelReadError> {
        Err(mod_api::LevelReadError::Unavailable)
    }

    fn entity_residency(&self, entity: EntityRef) -> mod_api::EntityResidency {
        if self.find_player_by_entity(entity).is_some() {
            mod_api::EntityResidency::InPlace
        } else {
            mod_api::EntityResidency::Gone
        }
    }

    fn player_body(&self, player: PlayerRef) -> Option<PlayerBodyRef> {
        NativeHost::player_body(self, player)
    }
}

impl EntitiesHost for NativeHost {
    fn entity(&self, id: u32) -> Option<EntityRef> {
        self.online
            .iter()
            .any(|player| player.entity_id == id)
            .then(|| self.entity_ref_for(id))
            .flatten()
    }

    fn level(&self, dimension: &str) -> Option<LevelRef> {
        (dimension == self.level.dimension_id()).then_some(self.level)
    }
}

impl PlayersHost for NativeHost {
    fn player(&self, uuid: u128) -> Option<PlayerRef> {
        self.player_ref_for(uuid)
    }
}

impl Players for NativeHost {
    fn server_players(&self) -> Vec<PlayerRef> {
        self.online
            .iter()
            .filter_map(|player| self.player_ref_for(player.uuid))
            .collect()
    }

    fn player_by_name(&self, name: &str) -> Option<PlayerRef> {
        let player = self
            .online
            .iter()
            .find(|player| player.name.eq_ignore_ascii_case(name))?;
        self.player_ref_for(player.uuid)
    }

    fn acting_player(&self) -> Option<PlayerRef> {
        self.acting.and_then(|uuid| self.player_ref_for(uuid))
    }
}

impl LivingHost for NativeHost {
    fn living(&self, _entity: EntityRef) -> Option<mod_api::LivingRef> {
        None
    }
}

impl EntityIdentityBackend for NativeHost {
    fn entity_name(&self, entity: EntityRef) -> Option<String> {
        self.find_player_by_entity(entity)
            .map(|player| player.name.clone())
    }

    fn entity_level(&self, entity: EntityRef) -> Option<LevelRef> {
        self.find_player_by_entity(entity)
            .map(|player| player.level)
    }
}

impl EntityStanceBackend for NativeHost {
    fn entity_spectator(&self, entity: EntityRef) -> Option<bool> {
        self.find_player_by_entity(entity).map(|_| false)
    }

    fn entity_is_shift_key_down(&self, entity: EntityRef) -> Option<bool> {
        self.find_player_by_entity(entity).map(|_| false)
    }

    fn entity_is_crouching(&self, entity: EntityRef) -> Option<bool> {
        self.find_player_by_entity(entity).map(|_| false)
    }

    fn entity_is_sprinting(&self, entity: EntityRef) -> Option<bool> {
        self.find_player_by_entity(entity).map(|_| false)
    }

    fn entity_is_swimming(&self, entity: EntityRef) -> Option<bool> {
        self.find_player_by_entity(entity).map(|_| false)
    }

    fn entity_pose(&self, entity: EntityRef) -> Option<&'static str> {
        self.find_player_by_entity(entity).map(|_| "standing")
    }
}

impl ScoreboardServerHost for NativeHost {
    fn objective(&self, _name: &str) -> Option<mod_api::ObjectiveRef> {
        None
    }

    fn visit_objectives(
        &self,
        _visit: &mut dyn FnMut(mod_api::ObjectiveRef) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, ServerReadError> {
        Ok(ControlFlow::Continue(()))
    }

    fn add_objective(
        &mut self,
        _name: &str,
        _criteria: &str,
        _display_name: Text,
        _render_type: mod_api::ObjectiveRenderType,
    ) -> Result<mod_api::ObjectiveRef, ObjectiveError> {
        Err(ObjectiveError::NameTaken)
    }

    fn display_slot_objective(&self, _slot: mod_api::DisplaySlot) -> Option<mod_api::ObjectiveRef> {
        None
    }

    fn team(&self, _name: &str) -> Option<mod_api::TeamRef> {
        None
    }

    fn visit_teams(
        &self,
        _visit: &mut dyn FnMut(mod_api::TeamRef) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, ServerReadError> {
        Ok(ControlFlow::Continue(()))
    }

    fn add_team(&mut self, _name: &str) -> Result<mod_api::TeamRef, TeamError> {
        Err(TeamError::NameTaken)
    }

    fn holder_team(&self, _holder: mod_api::ScoreHolder) -> Option<mod_api::TeamRef> {
        None
    }
}

impl EntityPositionBackend for NativeHost {
    fn entity_position(&self, entity: EntityRef) -> Option<[f64; 3]> {
        self.find_player_by_entity(entity)
            .map(|player| player.position)
    }

    fn entity_rotation(&self, entity: EntityRef) -> Option<[f32; 2]> {
        self.find_player_by_entity(entity).map(|_| [0.0, 0.0])
    }
}

impl PlayerInventoryBackend for NativeHost {
    fn player_selected_slot(&self, player: PlayerRef) -> Option<usize> {
        self.find_player_by_ref(player).map(|_| 0)
    }

    fn player_inventory_slots(
        &self,
        player: PlayerRef,
        read: &mut dyn for<'a> FnMut(InventoryView<'a>),
    ) -> Option<()> {
        self.find_player_by_ref(player)?;
        read(InventoryView::new(0..43, &|_| None, &|_, _| None));
        Some(())
    }

    fn player_ender_chest(
        &self,
        player: PlayerRef,
        read: &mut dyn for<'a> FnMut(InventoryView<'a>),
    ) -> Option<()> {
        self.find_player_by_ref(player)?;
        read(InventoryView::new(0..27, &|_| None, &|_, _| None));
        Some(())
    }
}

impl PlayerModesBackend for NativeHost {
    fn player_has_infinite_materials(&self, player: PlayerRef) -> Option<bool> {
        self.find_player_by_ref(player).map(|_| false)
    }

    fn player_can_use_game_master_blocks(&self, player: PlayerRef) -> Option<bool> {
        self.find_player_by_ref(player).map(|_| false)
    }

    fn player_game_mode(&self, player: PlayerRef) -> Option<GameMode> {
        self.find_player_by_ref(player).map(|_| GameMode::Survival)
    }

    fn player_is_creative(&self, player: PlayerRef) -> Option<bool> {
        self.find_player_by_ref(player).map(|_| false)
    }

    fn player_is_spectator(&self, player: PlayerRef) -> Option<bool> {
        self.find_player_by_ref(player).map(|_| false)
    }

    fn player_may_build(&self, player: PlayerRef) -> Option<bool> {
        self.find_player_by_ref(player).map(|_| true)
    }

    fn player_abilities(&self, _player: PlayerRef) -> Option<PlayerAbilities> {
        None
    }

    fn player_may_fly(&self, player: PlayerRef) -> Option<bool> {
        self.find_player_by_ref(player).map(|_| false)
    }
}

impl PlayerSessionBackend for NativeHost {
    fn player_address(&self, player: PlayerRef) -> Option<&str> {
        self.find_player_by_ref(player).map(|_| "127.0.0.1")
    }

    fn player_name(&self, player: PlayerRef) -> Option<&str> {
        self.find_player_by_ref(player)
            .map(|player| player.name.as_str())
    }

    fn player_profile(&self, player: PlayerRef) -> Option<mod_api::GameProfile<'_>> {
        self.find_player_by_ref(player)
            .map(|player| player.profile.profile())
    }

    fn player_permission_level(&self, player: PlayerRef) -> Option<u8> {
        self.find_player_by_ref(player)
            .map(|player| player.permission_level)
    }

    fn player_is_singleplayer_owner(&self, _player: PlayerRef) -> bool {
        false
    }

    fn player_text_filtering(&self, player: PlayerRef) -> Option<bool> {
        self.find_player_by_ref(player).map(|_| false)
    }

    fn player_language(&self, player: PlayerRef) -> Option<&str> {
        self.find_player_by_ref(player).map(|_| "en_us")
    }

    fn player_persistent_data(&self, player: PlayerRef) -> Option<&mod_api::Compound> {
        let _ = self.find_player_by_ref(player)?;
        None
    }

    fn player_client_brand(&self, player: PlayerRef) -> Option<&str> {
        self.find_player_by_ref(player).map(|_| "vanilla")
    }

    fn player_connection_type(&self, player: PlayerRef) -> Option<mod_api::ConnectionType> {
        self.find_player_by_ref(player)
            .map(|_| mod_api::ConnectionType::Other)
    }

    fn player_announced_channels(&self, player: PlayerRef) -> Option<Arc<[String]>> {
        self.find_player_by_ref(player);
        Some(Arc::from(Vec::<String>::new()))
    }

    fn player_sees(
        &self,
        viewer: PlayerRef,
        target: PlayerRef,
    ) -> Result<bool, PlayerWorldRefusal> {
        if self.find_player_by_ref(viewer).is_none() || self.find_player_by_ref(target).is_none() {
            return Err(PlayerWorldRefusal::Stale);
        }
        Ok(true)
    }

    fn player_latency(&self, player: PlayerRef) -> Result<i32, PlayerWorldRefusal> {
        if self.find_player_by_ref(player).is_some() {
            Ok(0)
        } else {
            Err(PlayerWorldRefusal::Stale)
        }
    }

    fn player_hidden(&self, player: PlayerRef) -> Result<Option<u8>, PlayerWorldRefusal> {
        if self.find_player_by_ref(player).is_some() {
            Ok(None)
        } else {
            Err(PlayerWorldRefusal::Stale)
        }
    }

    fn player_nickname(&self, player: PlayerRef) -> Result<Option<&str>, PlayerWorldRefusal> {
        if self.find_player_by_ref(player).is_some() {
            Ok(None)
        } else {
            Err(PlayerWorldRefusal::Stale)
        }
    }

    fn player_post_effects(
        &self,
        player: PlayerRef,
    ) -> Result<Vec<mod_api::Identifier>, PlayerWorldRefusal> {
        if self.find_player_by_ref(player).is_some() {
            Ok(Vec::new())
        } else {
            Err(PlayerWorldRefusal::Stale)
        }
    }
}

impl PlayerSessionBackendMut for NativeHost {
    fn player_send_ping(
        &mut self,
        player: PlayerRef,
        _id: i32,
    ) -> Result<(), mod_api::PlayerPingRefusal> {
        if self.find_player_by_ref(player).is_some() {
            Ok(())
        } else {
            Err(mod_api::PlayerPingRefusal::Stale)
        }
    }

    fn player_disconnect(
        &mut self,
        _player: PlayerRef,
        _reason: Text,
    ) -> Result<bool, TextFormError> {
        Ok(false)
    }

    fn player_set_nickname(&mut self, player: PlayerRef, _nickname: Option<&str>) -> bool {
        self.find_player_by_ref(player).is_some()
    }

    fn player_hide(&mut self, player: PlayerRef, _level: Option<u8>) -> bool {
        self.find_player_by_ref(player).is_some()
    }

    fn player_set_persistent_data_key(
        &mut self,
        player: PlayerRef,
        _key: &mod_api::JavaString,
        _value: Option<&mod_api::Tag>,
    ) -> Result<(), mod_api::PlayerPersistentDataError> {
        if self.find_player_by_ref(player).is_some() {
            Ok(())
        } else {
            Err(mod_api::PlayerPersistentDataError::Stale)
        }
    }

    fn player_add_post_effect(
        &mut self,
        player: PlayerRef,
        _effect: &Identifier,
    ) -> Result<bool, PlayerWorldRefusal> {
        if self.find_player_by_ref(player).is_some() {
            Ok(false)
        } else {
            Err(PlayerWorldRefusal::Stale)
        }
    }

    fn player_remove_post_effect(
        &mut self,
        player: PlayerRef,
        _effect: &Identifier,
    ) -> Result<bool, PlayerWorldRefusal> {
        if self.find_player_by_ref(player).is_some() {
            Ok(false)
        } else {
            Err(PlayerWorldRefusal::Stale)
        }
    }

    fn player_clear_post_effects(&mut self, player: PlayerRef) -> Result<bool, PlayerWorldRefusal> {
        if self.find_player_by_ref(player).is_some() {
            Ok(false)
        } else {
            Err(PlayerWorldRefusal::Stale)
        }
    }
}

impl PlayerExperienceBackend for NativeHost {
    fn player_exp_cooldown(&self, _player: PlayerRef) -> Option<u32> {
        None
    }

    fn player_experience(&self, _player: PlayerRef) -> Option<PlayerExperience> {
        None
    }

    fn player_xp_needed_for_next_level(&self, _player: PlayerRef) -> Option<i32> {
        None
    }
}

impl PlayerExperienceBackendMut for NativeHost {
    fn player_set_exp_cooldown(&mut self, player: PlayerRef, _ticks: u32) -> bool {
        self.find_player_by_ref(player).is_some()
    }

    fn player_set_experience_points(&mut self, player: PlayerRef, _points: i32) -> bool {
        self.find_player_by_ref(player).is_some()
    }

    fn player_set_experience_levels(&mut self, player: PlayerRef, _levels: i32) -> bool {
        self.find_player_by_ref(player).is_some()
    }

    fn player_set_total_experience(&mut self, player: PlayerRef, _total: i32) -> bool {
        self.find_player_by_ref(player).is_some()
    }

    fn player_give_experience_points(&mut self, player: PlayerRef, _points: i32) -> bool {
        self.find_player_by_ref(player).is_some()
    }

    fn player_repair_items_with_xp(&mut self, _player: PlayerRef, _points: i32) -> Option<i32> {
        None
    }

    fn player_give_levels(&mut self, player: PlayerRef, _levels: i32) -> bool {
        self.find_player_by_ref(player).is_some()
    }
}

impl PlayerMessagesBackendMut for NativeHost {
    fn player_tell(&mut self, player: PlayerRef, _line: Text) -> Result<bool, TextFormError> {
        Ok(self.find_player_by_ref(player).is_some())
    }

    fn player_action_bar(&mut self, player: PlayerRef, _line: Text) -> Result<bool, TextFormError> {
        Ok(self.find_player_by_ref(player).is_some())
    }

    fn player_tab_list(
        &mut self,
        player: PlayerRef,
        _header: &Text,
        _footer: &Text,
    ) -> Result<bool, TextFormError> {
        Ok(self.find_player_by_ref(player).is_some())
    }

    fn player_set_sidebar(
        &mut self,
        player: PlayerRef,
        _sidebar: Option<Sidebar>,
    ) -> Result<bool, TextFormError> {
        Ok(self.find_player_by_ref(player).is_some())
    }

    fn player_send_map(&mut self, player: PlayerRef, _map_id: i32, colors: &[u8]) -> bool {
        colors.len() == 16384 && self.find_player_by_ref(player).is_some()
    }

    fn player_stop_sound(
        &mut self,
        player: PlayerRef,
        _sound: Option<&str>,
        _source: Option<SoundSource>,
    ) -> bool {
        self.find_player_by_ref(player).is_some()
    }

    fn player_play_sound(
        &mut self,
        player: PlayerRef,
        _sound: &str,
        _source: SoundSource,
        _volume: f32,
        _pitch: f32,
    ) -> bool {
        self.find_player_by_ref(player).is_some()
    }
}

impl PlayerFoodBackend for NativeHost {
    fn player_needs_food(&self, player: PlayerRef) -> Option<bool> {
        self.find_player_by_ref(player).map(|_| false)
    }

    fn player_has_enough_food(&self, player: PlayerRef) -> Option<bool> {
        self.find_player_by_ref(player).map(|_| true)
    }

    fn player_can_eat(&self, player: PlayerRef, always: bool) -> Option<bool> {
        self.find_player_by_ref(player).map(|_| always)
    }

    fn player_food(&self, _player: PlayerRef) -> Option<PlayerFood> {
        None
    }
}

impl PlayerFoodBackendMut for NativeHost {
    fn player_feed(
        &mut self,
        player: PlayerRef,
        _nutrition: i32,
        _saturation_modifier: f32,
    ) -> bool {
        self.find_player_by_ref(player).is_some()
    }

    fn player_add_exhaustion(&mut self, player: PlayerRef, _amount: f32) -> bool {
        self.find_player_by_ref(player).is_some()
    }

    fn player_set_food_level(&mut self, player: PlayerRef, _level: i32) -> bool {
        self.find_player_by_ref(player).is_some()
    }

    fn player_set_saturation(&mut self, player: PlayerRef, _saturation: f32) -> bool {
        self.find_player_by_ref(player).is_some()
    }

    fn player_set_exhaustion(&mut self, player: PlayerRef, _exhaustion: f32) -> bool {
        self.find_player_by_ref(player).is_some()
    }
}

impl PlayerWorldBackend for NativeHost {
    fn player_level(&self, player: PlayerRef) -> Option<LevelRef> {
        self.find_player_by_ref(player).map(|player| player.level)
    }

    fn player_dimension(&self, player: PlayerRef) -> Option<Identifier> {
        let level = self.player_level(player)?;
        Identifier::parse(level.dimension_id()).ok()
    }
}

impl LevelBlocksBackend for NativeHost {
    fn level_block_state(&self, level: LevelRef, pos: [i32; 3]) -> Option<BlockState> {
        (level == self.level).then(|| self.block_state_at(pos))
    }

    fn level_block(&self, level: LevelRef, pos: [i32; 3]) -> Option<BlockKey> {
        (level == self.level).then(|| self.block_state_at(pos).block())
    }
}

impl LevelBlocksBackendMut for NativeHost {
    fn level_set_block(
        &mut self,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockState,
        _flags: BlockUpdateFlags,
    ) -> Result<bool, LevelWriteError> {
        if level != self.level {
            return Err(LevelWriteError::Stale);
        }
        let previous = self.block_state_at(pos);
        if previous == state {
            return Ok(false);
        }
        self.blocks.insert(pos, state);
        Ok(true)
    }
}

impl WorldEditBackendMut for NativeHost {
    fn level_edit_blocks(
        &mut self,
        level: LevelRef,
        edit: &BlockEdit,
    ) -> Result<u64, BlockEditError> {
        if level != self.level {
            return Err(BlockEditError::Stale);
        }
        let mut changed = 0u64;
        for run in &edit.runs {
            let state = *edit
                .palette
                .get(run.block as usize)
                .ok_or(BlockEditError::PaletteOutOfRange)?;
            for offset in 0..run.height {
                let pos = [run.x, run.y.saturating_add(offset as i32), run.z];
                let previous = self.block_state_at(pos);
                if previous != state {
                    self.blocks.insert(pos, state);
                    changed += 1;
                }
            }
        }
        Ok(changed)
    }
}

impl BlockStatesHost for NativeHost {
    fn fluid_key(&self, id: &str) -> Option<FluidKey> {
        mod_api::__private::fluid_key(id)
    }

    fn block_state_id(&self, name: &str) -> Option<BlockState> {
        let canonical = if name.contains(':') {
            name.to_owned()
        } else {
            format!("minecraft:{name}")
        };
        mod_api::__private::block_key(&canonical)
            .map(|key| mod_api::__private::block_state_from_ordinal(key, 0))
    }

    fn block_state_string(&self, state: BlockState) -> Option<String> {
        mod_api::__private::block_key_id(state.block()).map(str::to_owned)
    }
}

impl PlayerProgressBackend for NativeHost {
    fn player_advancement_progress(
        &self,
        player: PlayerRef,
        id: &Identifier,
    ) -> Option<AdvancementProgress> {
        let criteria = self
            .advancements
            .get(&(player.uuid(), id.to_string()))?
            .iter()
            .map(|name| {
                CriterionProgress::new(name.clone(), Some("2026-01-01 00:00:00 Z".to_owned()))
            })
            .collect::<Vec<_>>();
        let requirements = criteria
            .iter()
            .map(|criterion| vec![criterion.name.clone()])
            .collect::<Vec<_>>();
        let done = !criteria.is_empty();
        let completed_requirements = if done { requirements.len() as u32 } else { 0 };
        Some(AdvancementProgress::new(
            criteria,
            requirements,
            completed_requirements,
            done,
        ))
    }
}

impl PlayerProgressBackendMut for NativeHost {
    fn player_award_advancement(
        &mut self,
        player: PlayerRef,
        id: &Identifier,
        criterion: Option<&str>,
    ) -> Result<bool, AdvancementError> {
        if self.find_player_by_ref(player).is_none() {
            return Err(AdvancementError::PlayerUnavailable);
        }
        let entry = self
            .advancements
            .entry((player.uuid(), id.to_string()))
            .or_default();
        match criterion {
            Some(name) => Ok(entry.insert(name.to_owned())),
            None => {
                let changed = entry.is_empty();
                entry.insert("*".to_owned());
                Ok(changed)
            }
        }
    }

    fn player_revoke_advancement(
        &mut self,
        player: PlayerRef,
        id: &Identifier,
        criterion: Option<&str>,
    ) -> Result<bool, AdvancementError> {
        if self.find_player_by_ref(player).is_none() {
            return Err(AdvancementError::PlayerUnavailable);
        }
        let key = (player.uuid(), id.to_string());
        match criterion {
            Some(name) => Ok(self
                .advancements
                .get_mut(&key)
                .is_some_and(|entry| entry.remove(name))),
            None => Ok(self.advancements.remove(&key).is_some()),
        }
    }
}

impl ServicesServerHost for NativeHost {
    fn commands(&mut self) -> &mut dyn Commands {
        &mut self.commands
    }

    fn levels(&self) -> &dyn Levels {
        &self.levels
    }

    fn messages(&self) -> &dyn Messages {
        &self.messages
    }

    fn players(&self) -> &dyn Players {
        self
    }

    fn runtime_levels(&mut self) -> &mut dyn mod_api::RuntimeLevels {
        &mut self.runtime_levels
    }

    fn profiles(&self) -> &dyn mod_api::Profiles {
        &self.profiles
    }
}

struct HostRuntimeLevels;

impl mod_api::RuntimeLevels for HostRuntimeLevels {
    fn open(
        &mut self,
        _id: &str,
        _level: mod_api::RuntimeLevel,
    ) -> Result<LevelRef, mod_api::RuntimeLevelError> {
        Err(mod_api::RuntimeLevelError::Unavailable)
    }

    fn unload(&mut self, _id: &str) -> Result<(), mod_api::RuntimeLevelError> {
        Err(mod_api::RuntimeLevelError::NotOpen)
    }

    fn delete(&mut self, _id: &str) -> Result<(), mod_api::RuntimeLevelError> {
        Ok(())
    }

    fn is_open(&mut self, _id: &str) -> bool {
        false
    }
}

struct HostProfiles;

impl mod_api::Profiles for HostProfiles {
    fn resolve_name(&self, _name: &str) -> mod_api::ProfileResolution {
        mod_api::ProfileResolution::Done(None)
    }

    fn resolve_id(&self, _uuid: u128) -> mod_api::ProfileResolution {
        mod_api::ProfileResolution::Done(None)
    }
}

struct HostLevels {
    level: LevelRef,
}

impl Levels for HostLevels {
    fn visit_levels(
        &self,
        visit: &mut dyn FnMut(LevelRef) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, ServerReadError> {
        Ok(visit(self.level))
    }
}

struct HostMessages;

impl Messages for HostMessages {
    fn broadcast(&self, _line: Text) -> Result<(), TextFormError> {
        Ok(())
    }
}

struct HostCommands {
    executed: Vec<String>,
}

impl Commands for HostCommands {
    fn run_command(&mut self, line: &str) -> bool {
        self.executed.push(line.to_owned());
        true
    }
}
