use std::ops::ControlFlow;

use mod_api::prelude::{
    BlockStatesHost, Commands, EntitiesHost, Levels, Messages, Players, PlayersHost,
    ServicesServerHost,
};
use mod_api::{
    BlockState, DimensionKey, EntityRef, FluidKey, Host, LevelRef, PlayerRef, ServerHost,
    ServerReadError, Text, TextFormError, TransactionContext, TransactionScopeError, WorldEpoch,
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

pub struct NativeHost {
    level: LevelRef,
    levels: HostLevels,
    players: HostPlayers,
    messages: HostMessages,
    commands: HostCommands,
}

impl NativeHost {
    pub fn new() -> Self {
        ensure_block_keys();
        let level = LevelRef::new(WorldEpoch::new(1), DimensionKey::OVERWORLD);
        Self {
            level,
            levels: HostLevels { level },
            players: HostPlayers,
            messages: HostMessages,
            commands: HostCommands,
        }
    }
}

impl Default for NativeHost {
    fn default() -> Self {
        Self::new()
    }
}

mod_api::impl_host_areas!(NativeHost, except(block_states, entities, players));
mod_api::impl_server_host_areas!(NativeHost, except(services));

impl Host for NativeHost {}

impl ServerHost for NativeHost {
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

impl EntitiesHost for NativeHost {
    fn entity(&self, _id: u32) -> Option<EntityRef> {
        None
    }

    fn level(&self, dimension: &str) -> Option<LevelRef> {
        (dimension == self.level.dimension_id()).then_some(self.level)
    }
}

impl PlayersHost for NativeHost {
    fn player(&self, _uuid: u128) -> Option<PlayerRef> {
        None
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
        &self.players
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

struct HostPlayers;

impl Players for HostPlayers {
    fn server_players(&self) -> Vec<PlayerRef> {
        Vec::new()
    }

    fn player_by_name(&self, _name: &str) -> Option<PlayerRef> {
        None
    }

    fn acting_player(&self) -> Option<PlayerRef> {
        None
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
