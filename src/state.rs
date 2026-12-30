//! Persistent bridge state and scoped auxiliary sub-states.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

use sunrise_plugin_sdk::admin::{BanList, BanType, OperatorList, Whitelist};
use sunrise_plugin_sdk::command::{CommandDispatcher, CommandSpec};
use sunrise_plugin_sdk::error::SdkResult;
use sunrise_plugin_sdk::event::{EventBus, FaultRecord};
use sunrise_plugin_sdk::manager::PluginManager;
use sunrise_plugin_sdk::ops::FaultKind;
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
use crate::capabilities::inventory_tx::{BridgeEscrowHost, BridgeInventoryTxHost};
use crate::capabilities::loot::BridgeLootHost;
use crate::capabilities::network::BridgeNetworkHost;
use crate::host::admin_console::BridgeAdminConsoleHost;
use crate::host::audit::BridgeAuditSink;
use crate::host::chat::BridgeChatDeliveryHost;
use crate::host::config::BridgeConfigStore;
use crate::host::faults::BridgeFaultGovernor;
use crate::host::feedback::{BridgeFeedbackSink, BridgeLogger};
use crate::host::metrics::BridgeMetricsState;
use crate::host::permissions::BridgePermissionProvider;
use crate::host::profile::BridgePlayerProfileHost;
use crate::host::provenance::BridgeActorProvenanceHost;
use crate::host::snapshot::BridgeWorldSnapshotHost;
use crate::scheduler::BridgeFoliaScheduler;

/// Policy applied when a plugin registers a command or alias already owned by another plugin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CommandConflictPolicy {
    /// Fail plugin enablement on the first duplicate command or alias (default SDK behavior).
    #[default]
    Reject,
    /// Record the duplicate as non-blocking and keep enabling the rest of the plugin.
    SkipDuplicates,
}

/// A command or alias registration skipped under [`CommandConflictPolicy::SkipDuplicates`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandConflict {
    pub command: String,
    pub aliases: Vec<String>,
    pub message: String,
}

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

    pub fn metrics(&self) -> &BridgeMetricsState {
        &self.aux.metrics
    }

    pub fn fault_governor(&self) -> &BridgeFaultGovernor {
        &self.aux.faults
    }

    pub fn audit_sink(&self) -> &BridgeAuditSink {
        &self.aux.audit
    }

    pub fn admin_console(&self) -> &BridgeAdminConsoleHost {
        &self.aux.admin_console
    }

    pub fn chat_delivery(&self) -> &BridgeChatDeliveryHost {
        &self.aux.chat
    }

    pub fn player_profiles(&self) -> &BridgePlayerProfileHost {
        &self.aux.profile
    }

    pub fn provenance(&self) -> &BridgeActorProvenanceHost {
        &self.aux.provenance
    }

    pub fn world_snapshots(&self) -> &BridgeWorldSnapshotHost {
        &self.aux.snapshot
    }

    pub fn escrow(&self) -> &BridgeEscrowHost {
        &self.aux.escrow
    }

    pub fn metrics_mut(&mut self) -> &mut BridgeMetricsState {
        &mut self.aux.metrics
    }

    pub fn fault_governor_mut(&mut self) -> &mut BridgeFaultGovernor {
        &mut self.aux.faults
    }

    pub fn audit_sink_mut(&mut self) -> &mut BridgeAuditSink {
        &mut self.aux.audit
    }

    pub fn admin_console_mut(&mut self) -> &mut BridgeAdminConsoleHost {
        &mut self.aux.admin_console
    }

    pub fn chat_delivery_mut(&mut self) -> &mut BridgeChatDeliveryHost {
        &mut self.aux.chat
    }

    pub fn player_profiles_mut(&mut self) -> &mut BridgePlayerProfileHost {
        &mut self.aux.profile
    }

    pub fn provenance_mut(&mut self) -> &mut BridgeActorProvenanceHost {
        &mut self.aux.provenance
    }

    pub fn world_snapshots_mut(&mut self) -> &mut BridgeWorldSnapshotHost {
        &mut self.aux.snapshot
    }

    pub fn escrow_mut(&mut self) -> &mut BridgeEscrowHost {
        &mut self.aux.escrow
    }

    pub fn set_command_conflict_policy(&mut self, policy: CommandConflictPolicy) {
        self.aux.command_conflict_policy = policy;
    }

    pub fn command_conflict_policy(&self) -> CommandConflictPolicy {
        self.aux.command_conflict_policy
    }

    pub fn command_conflicts(&self) -> &[CommandConflict] {
        &self.aux.command_conflicts
    }

    pub(crate) fn resolve_command_conflict(
        &mut self,
        command: String,
        aliases: Vec<String>,
        result: SdkResult<()>,
    ) -> SdkResult<()> {
        let error = match result {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };
        let message = error.to_string();
        let is_duplicate =
            message.contains("command '") && message.contains("' is already owned by plugin '");
        if self.aux.command_conflict_policy == CommandConflictPolicy::SkipDuplicates && is_duplicate
        {
            self.aux.command_conflicts.push(CommandConflict {
                command,
                aliases,
                message,
            });
            return Ok(());
        }
        Err(error)
    }

    pub(crate) fn harvest_event_faults(&mut self) {
        let current = self.event_bus.faults();
        let previous = &self.aux.harvested_event_faults;
        let start = if previous.is_empty() {
            0
        } else {
            (0..=current.len().saturating_sub(previous.len()))
                .find(|&index| current[index..index + previous.len()] == previous[..])
                .map(|index| index + previous.len())
                .unwrap_or(0)
        };
        let new_faults: Vec<FaultRecord> = current[start..].to_vec();
        self.aux.harvested_event_faults = current;
        for fault in new_faults {
            let detail = format!("{}: {}", fault.event_name, fault.message);
            self.aux
                .faults
                .record_fault(&fault.plugin, FaultKind::Panic, &detail);
        }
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
    pub(crate) escrow: BridgeEscrowHost,
    pub(crate) network: BridgeNetworkHost,
    pub(crate) custom_entity: BridgeCustomEntityHost,
    pub(crate) advancement: BridgeAdvancementHost,
    pub(crate) loot: BridgeLootHost,
    pub(crate) enchantment: BridgeEnchantmentHost,
    pub(crate) metrics: BridgeMetricsState,
    pub(crate) faults: BridgeFaultGovernor,
    pub(crate) audit: BridgeAuditSink,
    pub(crate) admin_console: BridgeAdminConsoleHost,
    pub(crate) chat: BridgeChatDeliveryHost,
    pub(crate) profile: BridgePlayerProfileHost,
    pub(crate) provenance: BridgeActorProvenanceHost,
    pub(crate) snapshot: BridgeWorldSnapshotHost,
    pub(crate) harvested_event_faults: Vec<FaultRecord>,
    pub(crate) dispatch_depth: usize,
    pub(crate) dedicated: bool,
    pub(crate) world_running: bool,
    pub(crate) console_lines: VecDeque<String>,
    pub(crate) command_conflict_policy: CommandConflictPolicy,
    pub(crate) command_conflicts: Vec<CommandConflict>,
}

impl AuxState {
    pub(crate) fn new() -> Self {
        let data_dir = crate::host::config::default_data_dir();
        Self {
            config: BridgeConfigStore::new(&data_dir),
            logger: BridgeLogger::new(),
            data_dir: data_dir.clone(),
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
            escrow: BridgeEscrowHost::with_data_dir(&data_dir),
            network: BridgeNetworkHost::new(),
            custom_entity: BridgeCustomEntityHost::new(),
            advancement: BridgeAdvancementHost::new(),
            loot: BridgeLootHost::new(),
            enchantment: BridgeEnchantmentHost::new(),
            metrics: BridgeMetricsState::new(),
            faults: BridgeFaultGovernor::new(),
            audit: BridgeAuditSink::new(&data_dir),
            admin_console: BridgeAdminConsoleHost::new(),
            chat: BridgeChatDeliveryHost::new(),
            profile: BridgePlayerProfileHost::with_data_dir(&data_dir),
            provenance: BridgeActorProvenanceHost::new(),
            snapshot: BridgeWorldSnapshotHost::with_root(data_dir.join("snapshots")),
            harvested_event_faults: Vec::new(),
            dispatch_depth: 0,
            dedicated: false,
            world_running: true,
            console_lines: VecDeque::new(),
            command_conflict_policy: CommandConflictPolicy::Reject,
            command_conflicts: Vec::new(),
        }
    }

    pub(crate) fn with_data_dir(mut self, data_dir: impl Into<PathBuf>) -> Self {
        let data_dir = data_dir.into();
        self.config = BridgeConfigStore::new(&data_dir);
        self.audit = BridgeAuditSink::new(&data_dir);
        self.profile = BridgePlayerProfileHost::with_data_dir(&data_dir);
        self.escrow = BridgeEscrowHost::with_data_dir(&data_dir);
        self.snapshot = BridgeWorldSnapshotHost::with_root(data_dir.join("snapshots"));
        self.data_dir = data_dir;
        self
    }
}
