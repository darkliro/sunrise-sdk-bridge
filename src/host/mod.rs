//! Host and player lifecycle bridge seams.

pub mod admin_console;
pub mod audit;
pub mod chat;
pub mod config;
pub mod faults;
pub mod feedback;
pub mod metrics;
pub mod permissions;
pub mod players;
pub mod profile;
pub mod provenance;
pub mod registry;
pub mod snapshot;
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
use sunrise_plugin_sdk::item::MaterialId;
use sunrise_plugin_sdk::lifecycle::PluginLogger;
use sunrise_plugin_sdk::pdc::NamespacedKey;
use sunrise_plugin_sdk::permission::PermissionProvider;
use sunrise_plugin_sdk::player::{OfflinePlayer, Player};
use sunrise_plugin_sdk::plugin::ServiceRegistry;
use sunrise_plugin_sdk::recipe::RecipeRegistry;
use sunrise_plugin_sdk::scoreboard::Scoreboard;
use sunrise_plugin_sdk::server::{CommandHost, DynScheduler, PluginHost, ServerContext, TickPhase};
use sunrise_plugin_sdk::tags::{MobCategory, RegistryLookup};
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

pub(crate) fn cleanup_plugin_aux(ctx: &mut ActiveBridgeContext<'_>, name: &str) {
    ctx.state.aux.batch.cleanup_plugin(name);
    ctx.state.aux.chunk_world.cleanup_plugin(name);
    ctx.state.aux.effect.cleanup_plugin(name);
    ctx.state.aux.display.cleanup_plugin(name);
    ctx.state.aux.hologram.cleanup_plugin(name);
    ctx.state.aux.inventory_tx.cleanup_plugin(name);
    ctx.state.aux.network.cleanup_plugin(name);
    ctx.state.aux.custom_entity.cleanup_plugin(name);
    ctx.state.aux.advancement.cleanup_plugin(name);
    ctx.state.aux.loot.cleanup_plugin(name);
    ctx.state.aux.enchantment.cleanup_plugin(name);
    ctx.state.aux.admin_console.cleanup_plugin(name);
    ctx.state.aux.snapshot.cleanup_plugin(name);
    ctx.state.aux.folia.cancel_plugin(name);
}

pub fn cleanup_plugin(ctx: &mut ActiveBridgeContext<'_>, name: &str) {
    sunrise_plugin_sdk::manager::PluginManager::cleanup_plugin(ctx, name);
    cleanup_plugin_aux(ctx, name);
    ctx.state.aux.faults.reset_plugin(name);
}

impl RegistryLookup for ActiveBridgeContext<'_> {
    fn item_in_tag(&self, item: &MaterialId, tag: &NamespacedKey) -> bool {
        self.shared_host()
            .is_some_and(|host| registry::BridgeRegistryLookup::new(host).item_in_tag(item, tag))
    }

    fn item_tags(&self, item: &MaterialId) -> Vec<NamespacedKey> {
        self.shared_host()
            .map(|host| registry::BridgeRegistryLookup::new(host).item_tags(item))
            .unwrap_or_default()
    }

    fn block_in_tag(&self, block: &MaterialId, tag: &NamespacedKey) -> bool {
        self.shared_host()
            .is_some_and(|host| registry::BridgeRegistryLookup::new(host).block_in_tag(block, tag))
    }

    fn block_tags(&self, block: &MaterialId) -> Vec<NamespacedKey> {
        self.shared_host()
            .map(|host| registry::BridgeRegistryLookup::new(host).block_tags(block))
            .unwrap_or_default()
    }

    fn entity_type_in_tag(&self, entity_type: &NamespacedKey, tag: &NamespacedKey) -> bool {
        self.shared_host().is_some_and(|host| {
            registry::BridgeRegistryLookup::new(host).entity_type_in_tag(entity_type, tag)
        })
    }

    fn entity_type_tags(&self, entity_type: &NamespacedKey) -> Vec<NamespacedKey> {
        self.shared_host()
            .map(|host| registry::BridgeRegistryLookup::new(host).entity_type_tags(entity_type))
            .unwrap_or_default()
    }

    fn entity_type_category(&self, entity_type: &NamespacedKey) -> Option<MobCategory> {
        self.shared_host().and_then(|host| {
            registry::BridgeRegistryLookup::new(host).entity_type_category(entity_type)
        })
    }
}

impl ServerContext for ActiveBridgeContext<'_> {
    fn with_world(&mut self, id: &WorldId, f: &mut dyn FnMut(&mut dyn World)) -> bool {
        match self.server_host() {
            Some(host) => worlds::with_world(host, id, f),
            None => false,
        }
    }

    fn with_container_world(
        &mut self,
        id: &WorldId,
        f: &mut dyn FnMut(&mut dyn ContainerWorld),
    ) -> bool {
        match self.server_host() {
            Some(host) => worlds::with_container_world(host, id, f),
            None => false,
        }
    }

    fn batch_host(&mut self) -> Option<&mut dyn sunrise_plugin_sdk::capabilities::BatchHost> {
        Some(&mut self.state.aux.batch)
    }

    fn chunk_world_host(
        &mut self,
    ) -> Option<&mut dyn sunrise_plugin_sdk::chunk_world::ChunkWorldHost> {
        Some(&mut self.state.aux.chunk_world)
    }

    fn display_host(&mut self) -> Option<&mut dyn sunrise_plugin_sdk::display::DisplayHost> {
        Some(&mut self.state.aux.display)
    }

    fn inventory_tx_host(
        &mut self,
    ) -> Option<&mut dyn sunrise_plugin_sdk::inventory_tx::InventoryTxHost> {
        Some(&mut self.state.aux.inventory_tx)
    }

    fn network_host(&mut self) -> Option<&mut dyn sunrise_plugin_sdk::network::NetworkHost> {
        Some(&mut self.state.aux.network)
    }

    fn custom_entity_host(
        &mut self,
    ) -> Option<&mut dyn sunrise_plugin_sdk::custom_entity::CustomEntityHost> {
        Some(&mut self.state.aux.custom_entity)
    }

    fn effect_host(&mut self) -> Option<&mut dyn sunrise_plugin_sdk::effect::EffectHost> {
        Some(&mut self.state.aux.effect)
    }

    fn hologram_host(&mut self) -> Option<&mut dyn sunrise_plugin_sdk::hologram::HologramHost> {
        Some(&mut self.state.aux.hologram)
    }

    fn advancement_host(
        &mut self,
    ) -> Option<&mut dyn sunrise_plugin_sdk::advancement::AdvancementHost> {
        Some(&mut self.state.aux.advancement)
    }

    fn loot_host(&mut self) -> Option<&mut dyn sunrise_plugin_sdk::loot::LootHost> {
        Some(&mut self.state.aux.loot)
    }

    fn enchantment_host(
        &mut self,
    ) -> Option<&mut dyn sunrise_plugin_sdk::enchantment::EnchantmentHost> {
        Some(&mut self.state.aux.enchantment)
    }

    fn server_metrics_host(
        &mut self,
    ) -> Option<&mut dyn sunrise_plugin_sdk::server_metrics::ServerMetricsHost> {
        Some(&mut self.state.aux.metrics)
    }

    fn world_snapshot_host(
        &mut self,
    ) -> Option<&mut dyn sunrise_plugin_sdk::world_snapshot::WorldSnapshotHost> {
        Some(&mut self.state.aux.snapshot)
    }

    fn world_lifecycle_host(
        &mut self,
    ) -> Option<&mut dyn sunrise_plugin_sdk::world_snapshot::WorldLifecycleHost> {
        Some(&mut self.state.aux.chunk_world)
    }

    fn registry_lookup(&mut self) -> Option<&mut dyn RegistryLookup> {
        Some(self)
    }

    fn chat_delivery_host(
        &mut self,
    ) -> Option<&mut dyn sunrise_plugin_sdk::chat::ChatDeliveryHost> {
        Some(&mut self.state.aux.chat)
    }

    fn escrow_host(&mut self) -> Option<&mut dyn sunrise_plugin_sdk::escrow::EscrowHost> {
        Some(&mut self.state.aux.escrow)
    }

    fn player_profile_host(
        &mut self,
    ) -> Option<&mut dyn sunrise_plugin_sdk::profile::PlayerProfileHost> {
        Some(&mut self.state.aux.profile)
    }

    fn actor_provenance_host(
        &mut self,
    ) -> Option<&mut dyn sunrise_plugin_sdk::provenance::ActorProvenanceHost> {
        Some(&mut self.state.aux.provenance)
    }

    fn fault_governor(&mut self) -> Option<&mut dyn sunrise_plugin_sdk::ops::FaultGovernor> {
        Some(&mut self.state.aux.faults)
    }

    fn audit_sink(&mut self) -> Option<&mut dyn sunrise_plugin_sdk::ops::AuditSink> {
        Some(&mut self.state.aux.audit)
    }

    fn admin_console_host(
        &mut self,
    ) -> Option<&mut dyn sunrise_plugin_sdk::admin_panel::AdminConsoleHost> {
        Some(&mut self.state.aux.admin_console)
    }

    fn player_by_entity(&self, id: EntityId) -> Option<PlayerId> {
        self.server_host_ref()
            .and_then(|host| players::player_by_entity(host, id))
    }

    fn is_primary_thread(&self) -> bool {
        true
    }

    fn tick_phase(&self) -> TickPhase {
        worlds::tick_phase()
    }

    fn world_ids(&self) -> Vec<WorldId> {
        self.server_host_ref()
            .map(worlds::world_ids)
            .unwrap_or_default()
    }

    fn online_players(&self) -> Vec<PlayerRef> {
        self.server_host_ref()
            .map(players::online_players)
            .unwrap_or_default()
    }

    fn with_player(&mut self, id: PlayerId, f: &mut dyn FnMut(&mut dyn Player)) -> bool {
        match self.server_host() {
            Some(host) => players::with_player(host, id, f),
            None => false,
        }
    }

    fn player_by_name(&self, name: &str) -> Option<PlayerId> {
        self.server_host_ref()
            .and_then(|host| players::player_by_name(host, name))
    }

    fn online_player_ids(&self) -> Vec<PlayerId> {
        self.server_host_ref()
            .map(players::online_player_ids)
            .unwrap_or_default()
    }

    fn offline_player(&self, id: PlayerId) -> Option<&dyn OfflinePlayer> {
        self.state.aux.profile.offline_player(id)
    }

    fn offline_player_by_name(&self, name: &str) -> Option<&dyn OfflinePlayer> {
        self.state.aux.profile.offline_player_by_name(name)
    }

    fn broadcast(&mut self, msg: &Component) {
        let text = mod_api::Text::literal(msg.to_plain_text());
        if let Some(host) = self.server_host() {
            let _ = feedback::broadcast_message(host, &text);
        }
    }

    fn send_plugin_message(
        &mut self,
        player: PlayerId,
        channel: &str,
        data: &[u8],
    ) -> SdkResult<()> {
        match self.server_host() {
            Some(host) => feedback::send_plugin_message(host, player, channel, data),
            None => Err(SdkError::Unsupported(
                "plugin messages are unavailable in this hook context".to_owned(),
            )),
        }
    }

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
        self.state.aux.folia.folia_handle()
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
        let command = spec.name.clone();
        let aliases = spec.aliases.clone();
        let result = self.state.commands.register(owner, spec, handler);
        self.state
            .resolve_command_conflict(command, aliases, result)
    }

    fn register_command_with_completer(
        &mut self,
        owner: CommandOwner<'_>,
        spec: CommandSpec,
        handler: CommandHandler,
        completer: TabCompleter,
    ) -> SdkResult<()> {
        let command = spec.name.clone();
        let aliases = spec.aliases.clone();
        let result = self
            .state
            .commands
            .register_with_completer(owner, spec, handler, completer);
        self.state
            .resolve_command_conflict(command, aliases, result)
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
    fn cancel_plugin(&mut self, plugin: &str) -> usize {
        self.state.aux.folia.cancel_plugin(plugin)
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
