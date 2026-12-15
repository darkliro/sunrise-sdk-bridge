//! Minimal cdylib `.smod` starter: a plugin registered into `BridgeMod` and delegated hooks.

use mod_api::{
    Hooks, PlayerLoggedInEvent, RegisterCommandsEvent, ServerHost, ServerStoppingEvent,
    ServerTickEvent,
};
use sunrise_plugin_sdk::error::SdkResult;
use sunrise_plugin_sdk::manager::{Plugin, PluginContext};
use sunrise_plugin_sdk::plugin::PluginMeta;
use sunrise_sdk_bridge::BridgeMod;

pub const PLUGIN_NAME: &str = "plugin_starter";

pub struct StarterPlugin {
    meta: PluginMeta,
}

impl StarterPlugin {
    pub fn new() -> Self {
        Self {
            meta: PluginMeta::new(PLUGIN_NAME, env!("CARGO_PKG_VERSION"))
                .with_api_version(sunrise_plugin_sdk::plugin::ApiVersion::new(8, 0)),
        }
    }
}

impl Default for StarterPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for StarterPlugin {
    fn meta(&self) -> &PluginMeta {
        &self.meta
    }

    fn on_enable(&mut self, _ctx: &mut PluginContext<'_>) -> SdkResult<()> {
        Ok(())
    }

    fn on_disable(&mut self, _ctx: &mut PluginContext<'_>) -> SdkResult<()> {
        Ok(())
    }
}

pub struct StarterMod {
    bridge: BridgeMod,
}

impl StarterMod {
    pub fn new() -> Self {
        let bridge = BridgeMod::new();
        bridge
            .state()
            .plugins
            .register(Box::new(StarterPlugin::new()))
            .expect("starter plugin registers");
        Self { bridge }
    }

    pub fn bridge(&self) -> &BridgeMod {
        &self.bridge
    }
}

impl Default for StarterMod {
    fn default() -> Self {
        Self::new()
    }
}

#[mod_api::sunrise_mod]
impl Hooks for StarterMod {
    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut ServerTickEvent<'_>) {
        self.bridge.server_tick(host, event);
    }

    fn register_commands(&self, host: &mut dyn ServerHost, event: &mut RegisterCommandsEvent<'_>) {
        self.bridge.register_commands(host, event);
    }

    fn player_logged_in(&self, host: &mut dyn ServerHost, event: &mut PlayerLoggedInEvent<'_>) {
        self.bridge.player_logged_in(host, event);
    }

    fn server_stopping(&self, host: &mut dyn ServerHost, event: &mut ServerStoppingEvent) {
        self.bridge.server_stopping(host, event);
    }
}
