#![forbid(unsafe_code)]

//! Bridge between the Sunrise native mod API and the Sunrise plugin SDK.

pub mod commands;
pub mod events;
pub mod host;
pub mod world;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use mod_api::{Hooks, ServerHost};
use sunrise_plugin_sdk::command::{CommandDispatcher, CommandSpec};
use sunrise_plugin_sdk::event::EventBus;
use sunrise_plugin_sdk::manager::PluginManager;
use sunrise_plugin_sdk::plugin::ServiceRegistry;
use sunrise_plugin_sdk::scheduler::TestScheduler;
use sunrise_plugin_sdk::scoreboard::Scoreboard;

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
    pub(crate) aux: host::AuxState,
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
            aux: host::AuxState::new(),
        }
    }
}

/// The bridge mod root: owns the persistent SDK state behind a shared mutex.
#[derive(Clone)]
pub struct BridgeMod {
    state: Arc<Mutex<BridgeState>>,
}

impl Default for BridgeMod {
    fn default() -> Self {
        Self {
            state: Arc::new(Mutex::new(BridgeState::default())),
        }
    }
}

impl BridgeMod {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_data_dir(data_dir: impl Into<std::path::PathBuf>) -> Self {
        let mut state = BridgeState::default();
        state.aux = state.aux.with_data_dir(data_dir);
        Self {
            state: Arc::new(Mutex::new(state)),
        }
    }

    pub fn state(&self) -> std::sync::MutexGuard<'_, BridgeState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Scoped borrow of the server host for one callback, plus per-plugin panic isolation.
pub struct ActiveBridgeContext<'a> {
    host: &'a mut dyn ServerHost,
    pub state: &'a mut BridgeState,
    pub(crate) bridge_state: Option<Arc<Mutex<BridgeState>>>,
}

impl<'a> ActiveBridgeContext<'a> {
    pub fn new(host: &'a mut dyn ServerHost, state: &'a mut BridgeState) -> Self {
        Self {
            host,
            state,
            bridge_state: None,
        }
    }

    pub(crate) fn with_bridge_state(mut self, state: Arc<Mutex<BridgeState>>) -> Self {
        self.bridge_state = Some(state);
        self
    }

    pub fn host(&mut self) -> &mut dyn ServerHost {
        self.host
    }

    pub fn run_scoped<R>(
        &mut self,
        plugin: &str,
        f: impl FnOnce(&mut Self) -> R,
    ) -> Result<R, String> {
        catch_unwind(AssertUnwindSafe(|| f(self))).map_err(|payload| {
            let message = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("unknown panic");
            format!("plugin {plugin} panicked: {message}")
        })
    }
}

/// Restores the SDK plugin manager into bridge state even if a hook panics.
pub(crate) struct PluginManagerGuard<'a, 'b> {
    pub(crate) ctx: &'a mut ActiveBridgeContext<'b>,
    pub(crate) plugins: Option<PluginManager>,
}

impl<'a, 'b> PluginManagerGuard<'a, 'b> {
    pub(crate) fn take(ctx: &'a mut ActiveBridgeContext<'b>) -> Self {
        let plugins = std::mem::replace(&mut ctx.state.plugins, PluginManager::new());
        Self {
            ctx,
            plugins: Some(plugins),
        }
    }
}

impl Drop for PluginManagerGuard<'_, '_> {
    fn drop(&mut self) {
        if let Some(plugins) = self.plugins.take() {
            self.ctx.state.plugins = plugins;
        }
    }
}

#[mod_api::sunrise_mod]
impl Hooks for BridgeMod {
    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut mod_api::ServerTickEvent<'_>) {
        let mut state = self.state();
        let mut ctx = ActiveBridgeContext::new(host, &mut state);
        let _ = ctx.run_scoped("bridge", |ctx| events::on_server_tick(ctx, event));
    }

    fn register_commands(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::RegisterCommandsEvent<'_>,
    ) {
        let handle = Arc::clone(&self.state);
        let mut state = self.state();
        let mut ctx = ActiveBridgeContext::new(host, &mut state).with_bridge_state(handle);
        let _ = ctx.run_scoped("bridge", |ctx| commands::register_commands(ctx, event));
    }

    fn player_logged_in(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::PlayerLoggedInEvent<'_>,
    ) {
        let mut state = self.state();
        let mut ctx = ActiveBridgeContext::new(host, &mut state);
        let _ = ctx.run_scoped("bridge", |ctx| events::on_player_logged_in(ctx, event));
    }

    fn server_stopping(&self, host: &mut dyn ServerHost, event: &mut mod_api::ServerStoppingEvent) {
        let mut state = self.state();
        let mut ctx = ActiveBridgeContext::new(host, &mut state);
        let _ = ctx.run_scoped("bridge", |ctx| events::on_server_stopping(ctx, event));
    }
}
