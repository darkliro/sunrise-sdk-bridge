//! Persistent bridge state and scoped auxiliary sub-states.

use std::path::PathBuf;

use sunrise_plugin_sdk::admin::{BanList, BanType, OperatorList, Whitelist};
use sunrise_plugin_sdk::command::{CommandDispatcher, CommandSpec};
use sunrise_plugin_sdk::config::MemoryConfigStore;
use sunrise_plugin_sdk::event::EventBus;
use sunrise_plugin_sdk::feedback::RecordingFeedbackSink;
use sunrise_plugin_sdk::lifecycle::RecordingLogger;
use sunrise_plugin_sdk::manager::PluginManager;
use sunrise_plugin_sdk::permission::DenyAll;
use sunrise_plugin_sdk::plugin::ServiceRegistry;
use sunrise_plugin_sdk::recipe::RecipeRegistry;
use sunrise_plugin_sdk::scheduler::TestScheduler;
use sunrise_plugin_sdk::scoreboard::Scoreboard;

use crate::host::{config, feedback, permissions};
use crate::scheduler::UnavailableFoliaScheduler;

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
    pub(crate) config: MemoryConfigStore,
    pub(crate) logger: RecordingLogger,
    pub(crate) data_dir: PathBuf,
    pub(crate) recipes: RecipeRegistry,
    pub(crate) bans: BanList,
    pub(crate) whitelist: Whitelist,
    pub(crate) operators: OperatorList,
    pub(crate) permissions: DenyAll,
    pub(crate) feedback: RecordingFeedbackSink,
    pub(crate) folia: UnavailableFoliaScheduler,
    pub(crate) dispatch_depth: usize,
}

impl AuxState {
    pub(crate) fn new() -> Self {
        Self {
            config: config::new_config_store(),
            logger: RecordingLogger::new(),
            data_dir: config::default_data_dir(),
            recipes: RecipeRegistry::new(),
            bans: BanList::new(BanType::Name),
            whitelist: Whitelist::new(false),
            operators: OperatorList::new(),
            permissions: permissions::new_permission_provider(),
            feedback: feedback::new_feedback_sink(),
            folia: UnavailableFoliaScheduler,
            dispatch_depth: 0,
        }
    }

    pub(crate) fn with_data_dir(mut self, data_dir: impl Into<PathBuf>) -> Self {
        self.data_dir = data_dir.into();
        self
    }
}
