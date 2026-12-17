//! Host and player lifecycle bridge seams.

pub mod config;
pub mod feedback;
pub mod permissions;
pub mod players;
pub mod worlds;

use std::path::Path;

use sunrise_plugin_sdk::admin::{BanList, OperatorList, Whitelist};
use sunrise_plugin_sdk::command::{
    CommandDispatcher, CommandHandler, CommandOwner, CommandSpec, TabCompleter,
};
use sunrise_plugin_sdk::component::Component;
use sunrise_plugin_sdk::config::ConfigStore;
use sunrise_plugin_sdk::entity::EntityId;
use sunrise_plugin_sdk::error::{SdkError, SdkResult};
use sunrise_plugin_sdk::event::EventBus;
use sunrise_plugin_sdk::feedback::FeedbackSink;
use sunrise_plugin_sdk::folia::{
    AsyncScheduler, EntityScheduler, FoliaHost, FoliaSchedulerHandle, GlobalRegionScheduler,
    RegionScheduler,
};
use sunrise_plugin_sdk::identity::{PlayerId, PlayerRef, WorldId};
use sunrise_plugin_sdk::lifecycle::PluginLogger;
use sunrise_plugin_sdk::permission::PermissionProvider;
use sunrise_plugin_sdk::player::{OfflinePlayer, Player};
use sunrise_plugin_sdk::plugin::ServiceRegistry;
use sunrise_plugin_sdk::recipe::RecipeRegistry;
use sunrise_plugin_sdk::scoreboard::Scoreboard;
use sunrise_plugin_sdk::server::{CommandHost, DynScheduler, PluginHost, ServerContext, TickPhase};
use sunrise_plugin_sdk::world::{ContainerWorld, World};

use crate::runtime::ActiveBridgeContext;

pub fn tick_base_scheduler(ctx: &mut ActiveBridgeContext<'_>) -> usize {
    crate::scheduler::tick_base_scheduler(ctx)
}

pub fn disable_all_plugins(ctx: &mut ActiveBridgeContext<'_>) -> SdkResult<()> {
    let mut guard = crate::runtime::PluginManagerGuard::take(ctx);
    let crate::runtime::PluginManagerGuard {
        ctx: inner_ctx,
        plugins,
    } = &mut guard;
    match plugins.as_mut() {
        Some(plugins) => plugins.disable_all(&mut **inner_ctx),
        None => Ok(()),
    }
}

pub fn cleanup_plugin(ctx: &mut ActiveBridgeContext<'_>, name: &str) {
    sunrise_plugin_sdk::manager::PluginManager::cleanup_plugin(ctx, name);
}

impl ServerContext for ActiveBridgeContext<'_> {
    fn with_world(&mut self, _id: &WorldId, _f: &mut dyn FnMut(&mut dyn World)) -> bool {
        false
    }

    fn with_container_world(
        &mut self,
        _id: &WorldId,
        _f: &mut dyn FnMut(&mut dyn ContainerWorld),
    ) -> bool {
        false
    }

    fn batch_host(&mut self) -> Option<&mut dyn sunrise_plugin_sdk::capabilities::BatchHost> {
        None
    }

    fn chunk_world_host(
        &mut self,
    ) -> Option<&mut dyn sunrise_plugin_sdk::chunk_world::ChunkWorldHost> {
        None
    }

    fn display_host(&mut self) -> Option<&mut dyn sunrise_plugin_sdk::display::DisplayHost> {
        None
    }

    fn inventory_tx_host(
        &mut self,
    ) -> Option<&mut dyn sunrise_plugin_sdk::inventory_tx::InventoryTxHost> {
        None
    }

    fn network_host(&mut self) -> Option<&mut dyn sunrise_plugin_sdk::network::NetworkHost> {
        None
    }

    fn custom_entity_host(
        &mut self,
    ) -> Option<&mut dyn sunrise_plugin_sdk::custom_entity::CustomEntityHost> {
        None
    }

    fn effect_host(&mut self) -> Option<&mut dyn sunrise_plugin_sdk::effect::EffectHost> {
        None
    }

    fn hologram_host(&mut self) -> Option<&mut dyn sunrise_plugin_sdk::hologram::HologramHost> {
        None
    }

    fn player_by_entity(&self, _id: EntityId) -> Option<PlayerId> {
        None
    }

    fn is_primary_thread(&self) -> bool {
        true
    }

    fn tick_phase(&self) -> TickPhase {
        TickPhase::Idle
    }

    fn world_ids(&self) -> Vec<WorldId> {
        worlds::world_ids()
    }

    fn online_players(&self) -> Vec<PlayerRef> {
        players::online_players()
    }

    fn with_player(&mut self, _id: PlayerId, _f: &mut dyn FnMut(&mut dyn Player)) -> bool {
        false
    }

    fn player_by_name(&self, _name: &str) -> Option<PlayerId> {
        None
    }

    fn online_player_ids(&self) -> Vec<PlayerId> {
        players::online_player_ids()
    }

    fn offline_player(&self, _id: PlayerId) -> Option<&dyn OfflinePlayer> {
        None
    }

    fn offline_player_by_name(&self, _name: &str) -> Option<&dyn OfflinePlayer> {
        None
    }

    fn broadcast(&mut self, _msg: &Component) {}

    fn feedback_mut(&mut self) -> &mut dyn FeedbackSink {
        &mut self.state.aux.feedback
    }

    fn permissions(&self) -> &dyn PermissionProvider {
        &self.state.aux.permissions
    }

    fn permissions_mut(&mut self) -> &mut dyn PermissionProvider {
        &mut self.state.aux.permissions
    }

    fn config(&self) -> &dyn ConfigStore {
        &self.state.aux.config
    }

    fn logger(&self) -> &dyn PluginLogger {
        &self.state.aux.logger
    }

    fn data_dir(&self) -> &Path {
        &self.state.aux.data_dir
    }

    fn folia_handle(&self) -> FoliaSchedulerHandle {
        FoliaSchedulerHandle::new()
    }

    fn scheduler_mut(&mut self) -> &mut dyn DynScheduler {
        &mut self.state.scheduler
    }

    fn services(&self) -> &ServiceRegistry {
        &self.state.services
    }

    fn services_mut(&mut self) -> &mut ServiceRegistry {
        &mut self.state.services
    }

    fn scoreboard(&self) -> &Scoreboard {
        &self.state.scoreboard
    }

    fn scoreboard_mut(&mut self) -> &mut Scoreboard {
        &mut self.state.scoreboard
    }

    fn ban_list_mut(&mut self) -> &mut BanList {
        &mut self.state.aux.bans
    }

    fn whitelist_mut(&mut self) -> &mut Whitelist {
        &mut self.state.aux.whitelist
    }

    fn operators_mut(&mut self) -> &mut OperatorList {
        &mut self.state.aux.operators
    }

    fn register_command(
        &mut self,
        owner: CommandOwner<'_>,
        spec: CommandSpec,
        handler: CommandHandler,
    ) -> SdkResult<()> {
        self.state.commands.register(owner, spec, handler)
    }

    fn register_command_with_completer(
        &mut self,
        owner: CommandOwner<'_>,
        spec: CommandSpec,
        handler: CommandHandler,
        completer: TabCompleter,
    ) -> SdkResult<()> {
        self.state
            .commands
            .register_with_completer(owner, spec, handler, completer)
    }

    fn recipes_mut(&mut self) -> &mut RecipeRegistry {
        &mut self.state.aux.recipes
    }

    fn event_bus(&self) -> &EventBus {
        &self.state.event_bus
    }

    fn event_bus_mut(&mut self) -> &mut EventBus {
        &mut self.state.event_bus
    }

    fn global_scheduler_mut(&mut self) -> &mut dyn GlobalRegionScheduler {
        &mut self.state.aux.folia
    }

    fn region_scheduler_mut(&mut self) -> &mut dyn RegionScheduler {
        &mut self.state.aux.folia
    }

    fn entity_scheduler_mut(&mut self) -> &mut dyn EntityScheduler {
        &mut self.state.aux.folia
    }

    fn async_scheduler_mut(&mut self) -> &mut dyn AsyncScheduler {
        &mut self.state.aux.folia
    }

    fn dispatch_depth(&self) -> usize {
        self.state.aux.dispatch_depth
    }

    fn enter_dispatch(&mut self) -> SdkResult<()> {
        let state = &mut self.state.aux;
        if state.dispatch_depth >= sunrise_plugin_sdk::server::MAX_DISPATCH_DEPTH {
            return Err(SdkError::PluginError(
                "maximum event dispatch depth exceeded".to_owned(),
            ));
        }
        state.dispatch_depth += 1;
        Ok(())
    }

    fn exit_dispatch(&mut self) {
        let state = &mut self.state.aux;
        state.dispatch_depth = state.dispatch_depth.saturating_sub(1);
    }
}

impl CommandHost for ActiveBridgeContext<'_> {
    fn commands_mut(&mut self) -> &mut CommandDispatcher {
        &mut self.state.commands
    }
}

impl FoliaHost for ActiveBridgeContext<'_> {
    fn cancel_plugin(&mut self, _plugin: &str) -> usize {
        0
    }
}

impl PluginHost for ActiveBridgeContext<'_> {
    fn cancel_plugin_tasks(&mut self, name: &str) -> usize {
        self.state.scheduler.cancel_plugin_tasks(name)
    }

    fn revoke_plugin_generations(&mut self, name: &str) {
        let _ = self.state.scheduler.cancel_plugin_tasks(name);
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::state::AuxState;

    #[test]
    fn host_support_exposes_default_config_logger_and_data_dir() {
        let aux = AuxState::new();
        assert_eq!(aux.data_dir, PathBuf::from("plugins"));
        assert_eq!(
            aux.config
                .load_raw("sleeping.toml")
                .expect("memory config read"),
            None
        );
        aux.logger.info("host-test", "bridge host ready");
        assert!(!aux.logger.entries().is_empty());
    }
}
