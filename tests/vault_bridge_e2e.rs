use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use sunrise_plugin_sdk::error::SdkResult;
use sunrise_plugin_sdk::manager::{Plugin, PluginContext, PluginState};
use sunrise_plugin_sdk::plugin::{ApiVersion, PluginMeta};
use sunrise_vault::{VaultPlugin, VaultRegistry};

use sunrise_sdk_bridge::BridgeMod;

static NEXT_TEMP_DATA_DIR: AtomicU64 = AtomicU64::new(0);

struct TempDataDir {
    path: PathBuf,
}

impl TempDataDir {
    fn new(tag: &str) -> Self {
        let unique = NEXT_TEMP_DATA_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sunrise-sdk-bridge-{tag}-{}-{unique}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp data dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDataDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

struct PanicMarker;

struct PanickingPlugin {
    meta: PluginMeta,
}

impl PanickingPlugin {
    fn new() -> Self {
        Self {
            meta: PluginMeta::new("aaa-panicker", "0.1.0").with_api_version(ApiVersion::new(8, 0)),
        }
    }
}

impl Plugin for PanickingPlugin {
    fn meta(&self) -> &PluginMeta {
        &self.meta
    }

    fn on_enable(&mut self, ctx: &mut PluginContext<'_>) -> SdkResult<()> {
        ctx.register_service(Arc::new(PanicMarker))
    }

    fn on_disable(&mut self, _ctx: &mut PluginContext<'_>) -> SdkResult<()> {
        panic!("panicking sibling teardown");
    }
}

#[test]
fn vault_plugin_runs_and_tears_down_under_bridge_hooks() {
    let data_dir = TempDataDir::new("vault-lifecycle");
    let bridge = BridgeMod::with_data_dir(data_dir.path());
    let handle = bridge.clone();

    let vault = VaultPlugin::new();
    let registry = vault.registry();
    {
        let mut state = handle.state();
        state.plugins.register(Box::new(vault)).unwrap();
        state
            .plugins
            .register(Box::new(PanickingPlugin::new()))
            .unwrap();
    }

    let lifecycle: mod_api::LifecycleContext = mod_api::__private::built::LifecycleContext {
        authority: mod_api::Authority::IntegratedServer,
        epoch: mod_api::WorldEpoch::new(1),
        tick: mod_api::TickId::new(1),
    }
    .into();

    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "sunrise-sdk-bridge",
        Box::new(bridge),
    )]
    .into();

    mod_api::testing::with_mods(mods, || {
        let mut host = mod_api::testing::FakeHost::new();

        mod_api::dispatch_server_tick(
            &mut host,
            &lifecycle,
            mod_api::ServerTickPhase::ServerTickEnd {
                world_running: true,
            },
        );

        {
            let state = handle.state();
            assert_eq!(
                state.plugins.state(VaultPlugin::NAME),
                Some(&PluginState::Enabled)
            );
            assert_eq!(
                state.plugins.state("aaa-panicker"),
                Some(&PluginState::Enabled)
            );
            assert!(state.booted);
            let registered = state
                .services
                .get::<VaultRegistry>()
                .expect("vault registry service is registered");
            assert!(Arc::ptr_eq(&registered, &registry));
            assert!(registered.economy().is_some());
            assert!(registered.permission().is_some());
            assert!(registered.chat().is_some());
            assert_eq!(state.commands.command_count(), 1);
        }

        let mut native_commands: Vec<mod_api::Answered<mod_api::CommandRegistration>> = Vec::new();
        mod_api::dispatch_register_commands(&mut host, &mut native_commands);
        mod_api::dispatch_player_logged_in(&mut host, 42, "Alex");
        mod_api::dispatch_server_stopping(&mut host, true);

        {
            let state = handle.state();
            assert_eq!(
                state.plugins.state(VaultPlugin::NAME),
                Some(&PluginState::Disabled)
            );
            assert!(matches!(
                state.plugins.state("aaa-panicker"),
                Some(PluginState::Failed(_))
            ));
            assert!(state.services.is_empty());
            assert_eq!(state.commands.command_count(), 0);
        }
    });

    assert!(registry.economy().is_none());
    assert!(registry.permission().is_none());
    assert!(registry.chat().is_none());
}
