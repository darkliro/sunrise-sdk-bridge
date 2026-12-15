//! Host and player lifecycle bridge hooks.

use std::cell::UnsafeCell;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use sunrise_plugin_sdk::admin::{BanList, BanType, OperatorList, Whitelist};
use sunrise_plugin_sdk::command::{
    CommandDispatcher, CommandHandler, CommandOwner, CommandSpec, TabCompleter,
};
use sunrise_plugin_sdk::component::Component;
use sunrise_plugin_sdk::config::{ConfigStore, MemoryConfigStore};
use sunrise_plugin_sdk::entity::EntityId;
use sunrise_plugin_sdk::error::{ScheduleError, SdkError, SdkResult};
use sunrise_plugin_sdk::event::EventBus;
use sunrise_plugin_sdk::feedback::{FeedbackSink, RecordingFeedbackSink};
use sunrise_plugin_sdk::folia::{
    AsyncOnceTask, AsyncRepeatingTask, AsyncScheduler, EntityScheduler, FoliaHost, FoliaOwner,
    FoliaSchedulerHandle, FoliaTaskId, GlobalRegionScheduler, OnceTask, RegionScheduler,
    RepeatingTask,
};
use sunrise_plugin_sdk::identity::{PlayerId, PlayerRef, WorldId};
use sunrise_plugin_sdk::lifecycle::{PluginLogger, RecordingLogger};
use sunrise_plugin_sdk::manager::PluginManager;
use sunrise_plugin_sdk::permission::{DenyAll, PermissionProvider};
use sunrise_plugin_sdk::player::{OfflinePlayer, Player};
use sunrise_plugin_sdk::plugin::ServiceRegistry;
use sunrise_plugin_sdk::recipe::RecipeRegistry;
use sunrise_plugin_sdk::scheduler::TestScheduler;
use sunrise_plugin_sdk::scoreboard::Scoreboard;
use sunrise_plugin_sdk::server::{CommandHost, DynScheduler, PluginHost, ServerContext, TickPhase};
use sunrise_plugin_sdk::spatial::ChunkPos;
use sunrise_plugin_sdk::world::{ContainerWorld, World};

use crate::ActiveBridgeContext;

struct AuxState {
    config: MemoryConfigStore,
    logger: RecordingLogger,
    data_dir: PathBuf,
    recipes: RecipeRegistry,
    bans: BanList,
    whitelist: Whitelist,
    operators: OperatorList,
    permissions: DenyAll,
    feedback: RecordingFeedbackSink,
    folia: UnavailableFoliaScheduler,
    dispatch_depth: usize,
}

impl AuxState {
    fn new() -> Self {
        Self {
            config: MemoryConfigStore::new(),
            logger: RecordingLogger::new(),
            data_dir: PathBuf::from("plugins"),
            recipes: RecipeRegistry::new(),
            bans: BanList::new(BanType::Name),
            whitelist: Whitelist::new(false),
            operators: OperatorList::new(),
            permissions: DenyAll,
            feedback: RecordingFeedbackSink::new(),
            folia: UnavailableFoliaScheduler,
            dispatch_depth: 0,
        }
    }
}

struct HostAux(UnsafeCell<AuxState>);

// The bridge mutates host support only from the synchronous server thread.
unsafe impl Sync for HostAux {}

fn aux_cell() -> &'static UnsafeCell<AuxState> {
    static AUX: OnceLock<HostAux> = OnceLock::new();
    &AUX.get_or_init(|| HostAux(UnsafeCell::new(AuxState::new())))
        .0
}

fn aux() -> &'static AuxState {
    unsafe { &*aux_cell().get() }
}

fn aux_mut() -> &'static mut AuxState {
    unsafe { &mut *aux_cell().get() }
}

fn unsupported_schedule<T>() -> SdkResult<T> {
    Err(SdkError::Schedule(ScheduleError::Unsupported))
}

struct UnavailableFoliaScheduler;

impl GlobalRegionScheduler for UnavailableFoliaScheduler {
    fn run(&mut self, _owner: &FoliaOwner, _task: OnceTask) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn run_delayed(
        &mut self,
        _owner: &FoliaOwner,
        _delay: u64,
        _task: OnceTask,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn run_at_fixed_rate(
        &mut self,
        _owner: &FoliaOwner,
        _delay: u64,
        _period: u64,
        _task: RepeatingTask,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn cancel(&mut self, _owner: &FoliaOwner, _id: FoliaTaskId) -> SdkResult<()> {
        unsupported_schedule()
    }
}

impl RegionScheduler for UnavailableFoliaScheduler {
    fn run(
        &mut self,
        _owner: &FoliaOwner,
        _world: WorldId,
        _chunk: ChunkPos,
        _task: OnceTask,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn run_delayed(
        &mut self,
        _owner: &FoliaOwner,
        _world: WorldId,
        _chunk: ChunkPos,
        _delay: u64,
        _task: OnceTask,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn run_at_fixed_rate(
        &mut self,
        _owner: &FoliaOwner,
        _world: WorldId,
        _chunk: ChunkPos,
        _delay: u64,
        _period: u64,
        _task: RepeatingTask,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn cancel(&mut self, _owner: &FoliaOwner, _id: FoliaTaskId) -> SdkResult<()> {
        unsupported_schedule()
    }
}

impl EntityScheduler for UnavailableFoliaScheduler {
    fn run(
        &mut self,
        _owner: &FoliaOwner,
        _entity: EntityId,
        _task: OnceTask,
        _retired: Option<OnceTask>,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn run_delayed(
        &mut self,
        _owner: &FoliaOwner,
        _entity: EntityId,
        _delay: u64,
        _task: OnceTask,
        _retired: Option<OnceTask>,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn run_at_fixed_rate(
        &mut self,
        _owner: &FoliaOwner,
        _entity: EntityId,
        _delay: u64,
        _period: u64,
        _task: RepeatingTask,
        _retired: Option<OnceTask>,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn cancel(&mut self, _owner: &FoliaOwner, _id: FoliaTaskId) -> SdkResult<()> {
        unsupported_schedule()
    }
}

impl AsyncScheduler for UnavailableFoliaScheduler {
    fn run_now(&mut self, _owner: &FoliaOwner, _task: AsyncOnceTask) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn run_delayed(
        &mut self,
        _owner: &FoliaOwner,
        _delay: Duration,
        _task: AsyncOnceTask,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn run_at_fixed_rate(
        &mut self,
        _owner: &FoliaOwner,
        _delay: Duration,
        _period: Duration,
        _task: AsyncRepeatingTask,
    ) -> SdkResult<FoliaTaskId> {
        unsupported_schedule()
    }

    fn cancel(&mut self, _owner: &FoliaOwner, _id: FoliaTaskId) -> SdkResult<()> {
        unsupported_schedule()
    }
}

pub fn tick_base_scheduler(ctx: &mut ActiveBridgeContext<'_>) -> usize {
    tick_scheduler(&mut ctx.state.scheduler)
}

fn tick_scheduler(scheduler: &mut TestScheduler) -> usize {
    scheduler.tick();
    scheduler.current_tick() as usize
}

pub fn on_server_tick(
    ctx: &mut ActiveBridgeContext<'_>,
    _event: &mut mod_api::ServerTickEvent<'_>,
) {
    let _ = tick_base_scheduler(ctx);
}

pub fn disable_all_plugins(ctx: &mut ActiveBridgeContext<'_>) -> SdkResult<()> {
    let mut plugins = std::mem::take(&mut ctx.state.plugins);
    let result = plugins.disable_all(ctx);
    ctx.state.plugins = plugins;
    result
}

pub fn cleanup_plugin(ctx: &mut ActiveBridgeContext<'_>, name: &str) {
    PluginManager::cleanup_plugin(ctx, name);
}

pub fn on_player_logged_in(
    ctx: &mut ActiveBridgeContext<'_>,
    _event: &mut mod_api::PlayerLoggedInEvent<'_>,
) {
    let _ = ctx.host();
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
        Vec::new()
    }

    fn online_players(&self) -> Vec<PlayerRef> {
        Vec::new()
    }

    fn with_player(&mut self, _id: PlayerId, _f: &mut dyn FnMut(&mut dyn Player)) -> bool {
        false
    }

    fn player_by_name(&self, _name: &str) -> Option<PlayerId> {
        None
    }

    fn online_player_ids(&self) -> Vec<PlayerId> {
        Vec::new()
    }

    fn offline_player(&self, _id: PlayerId) -> Option<&dyn OfflinePlayer> {
        None
    }

    fn offline_player_by_name(&self, _name: &str) -> Option<&dyn OfflinePlayer> {
        None
    }

    fn broadcast(&mut self, _msg: &Component) {}

    fn feedback_mut(&mut self) -> &mut dyn FeedbackSink {
        &mut aux_mut().feedback
    }

    fn permissions(&self) -> &dyn PermissionProvider {
        &aux().permissions
    }

    fn permissions_mut(&mut self) -> &mut dyn PermissionProvider {
        &mut aux_mut().permissions
    }

    fn config(&self) -> &dyn ConfigStore {
        &aux().config
    }

    fn logger(&self) -> &dyn PluginLogger {
        &aux().logger
    }

    fn data_dir(&self) -> &Path {
        &aux().data_dir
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
        &mut aux_mut().bans
    }

    fn whitelist_mut(&mut self) -> &mut Whitelist {
        &mut aux_mut().whitelist
    }

    fn operators_mut(&mut self) -> &mut OperatorList {
        &mut aux_mut().operators
    }

    fn register_command(
        &mut self,
        owner: CommandOwner<'_>,
        spec: CommandSpec,
        handler: CommandHandler,
    ) -> SdkResult<()> {
        self.state
            .commands
            .register_for(owner.plugin(), spec, handler)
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
            .register_for_with_completer(owner.plugin(), spec, handler, completer)
    }

    fn recipes_mut(&mut self) -> &mut RecipeRegistry {
        &mut aux_mut().recipes
    }

    fn event_bus(&self) -> &EventBus {
        &self.state.event_bus
    }

    fn event_bus_mut(&mut self) -> &mut EventBus {
        &mut self.state.event_bus
    }

    fn global_scheduler_mut(&mut self) -> &mut dyn GlobalRegionScheduler {
        &mut aux_mut().folia
    }

    fn region_scheduler_mut(&mut self) -> &mut dyn RegionScheduler {
        &mut aux_mut().folia
    }

    fn entity_scheduler_mut(&mut self) -> &mut dyn EntityScheduler {
        &mut aux_mut().folia
    }

    fn async_scheduler_mut(&mut self) -> &mut dyn AsyncScheduler {
        &mut aux_mut().folia
    }

    fn dispatch_depth(&self) -> usize {
        aux().dispatch_depth
    }

    fn enter_dispatch(&mut self) -> SdkResult<()> {
        let state = aux_mut();
        if state.dispatch_depth >= sunrise_plugin_sdk::server::MAX_DISPATCH_DEPTH {
            return Err(SdkError::PluginError(
                "maximum event dispatch depth exceeded".to_owned(),
            ));
        }
        state.dispatch_depth += 1;
        Ok(())
    }

    fn exit_dispatch(&mut self) {
        let state = aux_mut();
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
    use super::*;
    use sunrise_plugin_sdk::scheduler::Scheduler;

    #[test]
    fn scheduler_drive_advances_base_scheduler() {
        let mut scheduler = TestScheduler::new();
        assert_eq!(tick_scheduler(&mut scheduler), 1);
        assert_eq!(scheduler.current_tick(), 1);
    }

    #[test]
    fn unavailable_folia_scheduler_returns_typed_unsupported() {
        let error = unsupported_schedule::<()>().expect_err("unavailable scheduler must refuse");
        assert!(matches!(
            error,
            SdkError::Schedule(ScheduleError::Unsupported)
        ));
    }

    #[test]
    fn host_support_exposes_default_config_logger_and_data_dir() {
        assert_eq!(aux().data_dir, PathBuf::from("plugins"));
        assert_eq!(
            aux()
                .config
                .load_raw("sleeping.toml")
                .expect("memory config read"),
            None
        );
        aux().logger.info("host-test", "bridge host ready");
        assert!(!aux().logger.entries().is_empty());
    }
}
