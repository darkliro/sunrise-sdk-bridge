use std::collections::BTreeMap;
use std::ops::ControlFlow;

use mod_api::prelude::{
    BlockStatesHost, Commands, EntitiesHost, EntityIdentityBackend, EntityPositionBackend,
    LevelBlocksBackend, LevelBlocksBackendMut, Levels, LivingHost, Messages,
    PlayerInventoryBackend, PlayerModesBackend, PlayerSessionBackend, PlayerWorldBackend, Players,
    PlayersHost, ServicesServerHost, WorldEditBackendMut,
};
use mod_api::{
    Backend, BackendMut, BackendMutRef, BackendRef, BlockEdit, BlockEditError, BlockKey,
    BlockState, BlockUpdateFlags, DimensionKey, EntityRef, FluidKey, GameMode, Host, Identifier,
    InventoryView, LevelRef, LevelWriteError, PlayerRef, ServerHost, ServerReadError, Text,
    TextFormError, TransactionContext, TransactionScopeError, WorldEpoch,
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
    level: LevelRef,
    permission_level: u8,
    position: [f64; 3],
}

pub struct NativeHost {
    level: LevelRef,
    levels: HostLevels,
    messages: HostMessages,
    commands: HostCommands,
    online: Vec<NativePlayer>,
    acting: Option<u128>,
    blocks: BTreeMap<[i32; 3], BlockState>,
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
            commands: HostCommands,
            online: Vec::new(),
            acting: None,
            blocks: BTreeMap::new(),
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
            level: self.level,
            permission_level,
            position: [0.0, 64.0, 0.0],
        });
        self.player_ref_for(uuid).expect("joined player resolves")
    }

    pub fn set_acting_player(&mut self, uuid: Option<u128>) {
        self.acting = uuid;
    }

    pub fn block_state_at(&self, pos: [i32; 3]) -> BlockState {
        self.blocks.get(&pos).copied().unwrap_or(self.air)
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
            .find(|player| player.entity_id == entity.id())
    }

    fn player_ref_for(&self, uuid: u128) -> Option<PlayerRef> {
        let player = self.find_player_by_uuid(uuid)?;
        Some(mod_api::__private::game::player_ref(
            EntityRef::new(self.level.epoch(), player.entity_id),
            player.uuid,
        ))
    }
}

impl Default for NativeHost {
    fn default() -> Self {
        Self::new()
    }
}

mod_api::impl_host_areas!(NativeHost, except(block_states, entities, living, players));
mod_api::impl_server_host_areas!(NativeHost, except(services));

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
        entity_position,
        level_blocks,
        player_inventory,
        player_modes,
        player_session,
        player_world
    )
);
impl BackendMut for NativeHost {}
mod_api::impl_backend_mut_areas!(NativeHost, except(level_blocks, world_edit));

impl EntitiesHost for NativeHost {
    fn entity(&self, id: u32) -> Option<EntityRef> {
        self.online
            .iter()
            .any(|player| player.entity_id == id)
            .then(|| EntityRef::new(self.level.epoch(), id))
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
}

impl PlayerSessionBackend for NativeHost {
    fn player_name(&self, player: PlayerRef) -> Option<&str> {
        self.find_player_by_ref(player)
            .map(|player| player.name.as_str())
    }

    fn player_permission_level(&self, player: PlayerRef) -> Option<u8> {
        self.find_player_by_ref(player)
            .map(|player| player.permission_level)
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

struct HostCommands;

impl Commands for HostCommands {}
