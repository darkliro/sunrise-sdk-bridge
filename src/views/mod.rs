//! SDK world, player, and entity views over native bridge handles.

pub mod entity;
pub mod player;
pub mod world;

pub use entity::EntityView;
pub use player::PlayerView;
pub use world::WorldView;

use std::collections::BTreeMap;

use mod_api::{
    BlockState as ModBlockState, GameMode as ModGameMode, GameRuleValue as ModGameRuleValue, Host,
};
use sunrise_plugin_sdk::environment::GameRuleValue;
use sunrise_plugin_sdk::item::MaterialId;
use sunrise_plugin_sdk::world::BlockState;
use sunrise_plugin_sdk::world_services::GameMode;

pub(crate) fn parse_block_state(raw: &str) -> BlockState {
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

pub(crate) fn format_block_state(state: &BlockState) -> String {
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

pub(crate) fn mod_block_state_to_sdk(host: &dyn Host, state: ModBlockState) -> BlockState {
    host.block_state_string(state)
        .map(|raw| parse_block_state(&raw))
        .unwrap_or_else(|| parse_block_state("minecraft:air"))
}

pub(crate) fn sdk_block_state_to_mod(host: &dyn Host, state: &BlockState) -> Option<ModBlockState> {
    host.block_state_id(&format_block_state(state))
}

pub(crate) fn mod_block_state_to_sdk_level(
    level: &dyn mod_api::LevelHost,
    state: ModBlockState,
) -> BlockState {
    level
        .state_string(state)
        .map(|raw| parse_block_state(&raw))
        .unwrap_or_else(|| parse_block_state("minecraft:air"))
}

pub(crate) fn sdk_block_state_to_mod_level(
    level: &dyn mod_api::LevelHost,
    state: &BlockState,
) -> Option<ModBlockState> {
    level.block_state_id(&format_block_state(state))
}

pub(crate) fn mod_rule_to_sdk(value: ModGameRuleValue) -> GameRuleValue {
    match value {
        ModGameRuleValue::Bool(value) => GameRuleValue::Bool(value),
        ModGameRuleValue::Int(value) => GameRuleValue::Int(value),
        _ => GameRuleValue::Int(0),
    }
}

pub(crate) fn sdk_rule_to_mod(value: GameRuleValue) -> ModGameRuleValue {
    match value {
        GameRuleValue::Bool(value) => ModGameRuleValue::Bool(value),
        GameRuleValue::Int(value) => ModGameRuleValue::Int(value),
        _ => ModGameRuleValue::Int(0),
    }
}

pub(crate) fn sdk_game_mode_to_mod(mode: GameMode) -> ModGameMode {
    match mode {
        GameMode::Survival => ModGameMode::Survival,
        GameMode::Creative => ModGameMode::Creative,
        GameMode::Adventure => ModGameMode::Adventure,
        GameMode::Spectator => ModGameMode::Spectator,
        _ => ModGameMode::Survival,
    }
}

pub(crate) fn mod_game_mode_to_sdk(mode: ModGameMode) -> GameMode {
    match mode {
        ModGameMode::Survival => GameMode::Survival,
        ModGameMode::Creative => GameMode::Creative,
        ModGameMode::Adventure => GameMode::Adventure,
        ModGameMode::Spectator => GameMode::Spectator,
    }
}

pub(crate) fn default_abilities() -> ModPlayerAbilities {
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

use mod_api::PlayerAbilities as ModPlayerAbilities;

#[cfg(test)]
pub(crate) mod test_support {
    use mod_api::prelude::{
        EntitiesBackend, EntityIdentityBackend, EntityPositionBackend, LevelRulesBackend,
        LevelTimeBackend,
    };
    use mod_api::{
        Backend, BackendRef, DimensionKey, EntityRef as ModEntityRef,
        GameRuleValue as ModRuleValue, Host, LevelReadError, LevelRef, ServerHost, WorldEpoch,
    };

    pub(crate) struct TestHost {
        pub(crate) game_time: i64,
        pub(crate) day_time: i64,
        pub(crate) difficulty: &'static str,
        pub(crate) rule: Option<ModRuleValue>,
        pub(crate) position: Option<[f64; 3]>,
        pub(crate) rotation: Option<[f32; 2]>,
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
    mod_api::impl_host_areas!(TestHost, except(living));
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

    impl mod_api::prelude::LivingHost for TestHost {
        fn living(&self, _entity: ModEntityRef) -> Option<mod_api::LivingRef> {
            None
        }
    }

    impl EntityIdentityBackend for TestHost {
        fn entity_name(&self, _entity: ModEntityRef) -> Option<String> {
            None
        }

        fn entity_custom_name(
            &self,
            _entity: ModEntityRef,
        ) -> Result<Option<mod_api::Text>, mod_api::TextFormError> {
            Ok(None)
        }

        fn entity_kind(&self, _entity: ModEntityRef) -> Option<mod_api::EntityTypeKey> {
            None
        }

        fn entity_level(&self, _entity: ModEntityRef) -> Option<LevelRef> {
            Some(LevelRef::new(WorldEpoch::new(1), DimensionKey::OVERWORLD))
        }
    }
}
