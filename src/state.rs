//! Persistent bridge state and scoped auxiliary sub-states.

use std::path::PathBuf;
use std::sync::Arc;

use sunrise_plugin_sdk::admin::{BanList, BanType, OperatorList, Whitelist};
use sunrise_plugin_sdk::command::{CommandDispatcher, CommandSpec};
use sunrise_plugin_sdk::event::EventBus;
use sunrise_plugin_sdk::manager::PluginManager;
use sunrise_plugin_sdk::permission::PermissionProvider;
use sunrise_plugin_sdk::plugin::ServiceRegistry;
use sunrise_plugin_sdk::recipe::RecipeRegistry;
use sunrise_plugin_sdk::scheduler::TestScheduler;
use sunrise_plugin_sdk::scoreboard::Scoreboard;

use crate::capabilities::advancement::BridgeAdvancementHost;
use crate::capabilities::batch::BridgeBatchHost;
use crate::capabilities::chunk_world::BridgeChunkWorldHost;
use crate::capabilities::custom_entity::BridgeCustomEntityHost;
use crate::capabilities::display::BridgeDisplayHost;
use crate::capabilities::effect::BridgeEffectHost;
use crate::capabilities::enchantment::BridgeEnchantmentHost;
use crate::capabilities::hologram::BridgeHologramHost;
use crate::capabilities::inventory_tx::BridgeInventoryTxHost;
use crate::capabilities::loot::BridgeLootHost;
use crate::capabilities::network::BridgeNetworkHost;
use crate::host::config::BridgeConfigStore;
use crate::host::feedback::{BridgeFeedbackSink, BridgeLogger};
use crate::host::permissions::BridgePermissionProvider;
use crate::scheduler::BridgeFoliaScheduler;

/// Persistent bridge state shared across every native hook callback.
pub struct BridgeState {
    pub event_bus: EventBus,
    pub services: ServiceRegistry,
    pub commands: CommandDispatcher,
    pub scoreboard: Scoreboard,
    pub scheduler: TestScheduler,
    pub plugins: PluginManager,
    pub booted: bool,
    pub(crate) sdk_commands: Vec<CommandSpec>,
    pub(crate) sdk_commands_snapshotted: bool,
    pub(crate) aux: AuxState,
}

impl BridgeState {
    pub fn permissions_mut(&mut self) -> &mut BridgePermissionProvider {
        &mut self.aux.permissions
    }

    pub fn set_permission_delegate(&mut self, delegate: Arc<dyn PermissionProvider + Send + Sync>) {
        self.aux.permissions.set_delegate(delegate);
    }

    pub fn clear_permission_delegate(&mut self) {
        self.aux.permissions.clear_delegate();
    }

    pub fn feedback_sink(&self) -> &BridgeFeedbackSink {
        &self.aux.feedback
    }

    pub fn feedback_sink_mut(&mut self) -> &mut BridgeFeedbackSink {
        &mut self.aux.feedback
    }

    pub fn batch_host(&self) -> &BridgeBatchHost {
        &self.aux.batch
    }

    pub fn batch_host_mut(&mut self) -> &mut BridgeBatchHost {
        &mut self.aux.batch
    }
}

impl Default for BridgeState {
    fn default() -> Self {
        Self {
            event_bus: EventBus::new(),
            services: ServiceRegistry::new(),
            commands: CommandDispatcher::new(),
            scoreboard: Scoreboard::new(),
            scheduler: TestScheduler::new(),
            plugins: PluginManager::new(),
            booted: false,
            sdk_commands: Vec::new(),
            sdk_commands_snapshotted: false,
            aux: AuxState::new(),
        }
    }
}

pub(crate) struct AuxState {
    pub(crate) config: BridgeConfigStore,
    pub(crate) logger: BridgeLogger,
    pub(crate) data_dir: PathBuf,
    pub(crate) recipes: RecipeRegistry,
    pub(crate) bans: BanList,
    pub(crate) whitelist: Whitelist,
    pub(crate) operators: OperatorList,
    pub(crate) permissions: BridgePermissionProvider,
    pub(crate) feedback: BridgeFeedbackSink,
    pub(crate) folia: BridgeFoliaScheduler,
    pub(crate) batch: BridgeBatchHost,
    pub(crate) chunk_world: BridgeChunkWorldHost,
    pub(crate) effect: BridgeEffectHost,
    pub(crate) display: BridgeDisplayHost,
    pub(crate) hologram: BridgeHologramHost,
    pub(crate) inventory_tx: BridgeInventoryTxHost,
    pub(crate) network: BridgeNetworkHost,
    pub(crate) custom_entity: BridgeCustomEntityHost,
    pub(crate) advancement: BridgeAdvancementHost,
    pub(crate) loot: BridgeLootHost,
    pub(crate) enchantment: BridgeEnchantmentHost,
    pub(crate) dispatch_depth: usize,
}

impl AuxState {
    pub(crate) fn new() -> Self {
        let data_dir = crate::host::config::default_data_dir();
        Self {
            config: BridgeConfigStore::new(&data_dir),
            logger: BridgeLogger::new(),
            data_dir,
            recipes: RecipeRegistry::new(),
            bans: BanList::new(BanType::Name),
            whitelist: Whitelist::new(false),
            operators: OperatorList::new(),
            permissions: BridgePermissionProvider::new(),
            feedback: BridgeFeedbackSink::new(),
            folia: BridgeFoliaScheduler::new(),
            batch: BridgeBatchHost::new(),
            chunk_world: BridgeChunkWorldHost::new(),
            effect: BridgeEffectHost::new(),
            display: BridgeDisplayHost::new(),
            hologram: BridgeHologramHost::new(),
            inventory_tx: BridgeInventoryTxHost::new(),
            network: BridgeNetworkHost::new(),
            custom_entity: BridgeCustomEntityHost::new(),
            advancement: BridgeAdvancementHost::new(),
            loot: BridgeLootHost::new(),
            enchantment: BridgeEnchantmentHost::new(),
            dispatch_depth: 0,
        }
    }

    pub(crate) fn with_data_dir(mut self, data_dir: impl Into<PathBuf>) -> Self {
        let data_dir = data_dir.into();
        self.config = BridgeConfigStore::new(&data_dir);
        self.data_dir = data_dir;
        self
    }
}
