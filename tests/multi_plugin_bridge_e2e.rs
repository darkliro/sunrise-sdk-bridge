use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use mod_api::testing::FakeHost;
use sunrise_essentials::{EssentialsPlugin, EssentialsService};
use sunrise_plugin_sdk::actor::{CommandActor, VecMessageSink};
use sunrise_plugin_sdk::error::SdkResult;
use sunrise_plugin_sdk::manager::{Plugin, PluginContext, PluginState};
use sunrise_plugin_sdk::plugin::{ApiVersion, CommandResult, PluginMeta};
use sunrise_plugin_sdk::server::ServerContext;
use sunrise_vault::VaultRegistry;

use sunrise_sdk_bridge::{ActiveBridgeContext, BridgeMod};

const ESSENTIALS_NAME: &str = "sunrise-essentials";
const ESSENTIALS_COMMAND_COUNT: usize = 66;

struct VaultRegistryPlugin {
    meta: PluginMeta,
    registry: Arc<VaultRegistry>,
}

impl VaultRegistryPlugin {
    fn new() -> Self {
        Self {
            meta: PluginMeta::new("sunrise-vault", "0.1.0").with_api_version(ApiVersion::new(8, 0)),
            registry: Arc::new(VaultRegistry::new()),
        }
    }
}

impl Plugin for VaultRegistryPlugin {
    fn meta(&self) -> &PluginMeta {
        &self.meta
    }

    fn on_enable(&mut self, ctx: &mut PluginContext<'_>) -> SdkResult<()> {
        ctx.register_service(Arc::clone(&self.registry))
    }
}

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

fn host_lifecycle() -> mod_api::LifecycleContext {
    mod_api::__private::built::LifecycleContext {
        authority: mod_api::Authority::IntegratedServer,
        epoch: mod_api::WorldEpoch::new(1),
        tick: mod_api::TickId::new(1),
    }
    .into()
}

fn dispatch_through_bridge(
    bridge: &BridgeMod,
    host: &mut FakeHost,
    actor: &CommandActor,
    line: &str,
) -> (SdkResult<CommandResult>, Vec<String>) {
    let dispatcher = {
        let mut state = bridge.state();
        std::mem::take(&mut state.commands)
    };
    let mut sink = VecMessageSink::new();
    let result = {
        let mut state = bridge.state();
        let mut ctx = ActiveBridgeContext::new(host, &mut state);
        dispatcher.dispatch(actor, &mut ctx, line, &mut sink)
    };
    {
        let mut state = bridge.state();
        state.commands = dispatcher;
    }
    (result, sink.0)
}

fn assert_all_capability_hosts_are_present(bridge: &BridgeMod, host: &mut FakeHost) {
    let mut state = bridge.state();
    let mut ctx = ActiveBridgeContext::new(host, &mut state);
    assert!(ctx.batch_host().is_some());
    assert!(ctx.chunk_world_host().is_some());
    assert!(ctx.display_host().is_some());
    assert!(ctx.inventory_tx_host().is_some());
    assert!(ctx.network_host().is_some());
    assert!(ctx.custom_entity_host().is_some());
    assert!(ctx.effect_host().is_some());
    assert!(ctx.hologram_host().is_some());
    assert!(ctx.advancement_host().is_some());
    assert!(ctx.loot_host().is_some());
    assert!(ctx.enchantment_host().is_some());
}

#[test]
fn vault_and_essentials_plugins_share_registry_and_tear_down_cleanly() {
    let data_dir = TempDataDir::new("vault-and-essentials");
    let bridge = BridgeMod::with_data_dir(data_dir.path());
    let handle = bridge.clone();
    let vault = VaultRegistryPlugin::new();
    let registry = Arc::clone(&vault.registry);
    let essentials = EssentialsPlugin::new();
    let service = essentials.service();
    {
        let mut state = handle.state();
        state.plugins.register(Box::new(vault)).unwrap();
        state.plugins.register(Box::new(essentials)).unwrap();
    }

    let lifecycle = host_lifecycle();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "sunrise-sdk-bridge",
        Box::new(bridge),
    )]
    .into();

    mod_api::testing::with_mods(mods, || {
        let mut host = FakeHost::new();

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
                state.plugins.state("sunrise-vault"),
                Some(&PluginState::Enabled)
            );
            assert_eq!(
                state.plugins.state(ESSENTIALS_NAME),
                Some(&PluginState::Enabled)
            );
            assert!(state.booted);

            let registered = state
                .services
                .get::<VaultRegistry>()
                .expect("vault registry service is registered");
            assert!(Arc::ptr_eq(&registered, &registry));
            assert!(state.services.get::<EssentialsService>().is_some());

            let economy = registry
                .economy()
                .expect("essentials registers its vault economy provider");
            assert_eq!(economy.name(), "SunriseEssentials");

            assert_eq!(state.commands.command_count(), ESSENTIALS_COMMAND_COUNT);
        }

        let mut native_commands: Vec<mod_api::Answered<mod_api::CommandRegistration>> = Vec::new();
        mod_api::dispatch_register_commands(&mut host, &mut native_commands);
        mod_api::dispatch_player_logged_in(&mut host, 42, "Alex");
        assert_eq!(service.join_count(), 1);
        assert!(service.deposit(42u128, 5000).is_ok());
        assert_eq!(service.balance(42u128), 5000);

        let (result, messages) = dispatch_through_bridge(
            &handle,
            &mut host,
            &CommandActor::console(),
            "/motd set Welcome to Sunrise",
        );
        assert!(
            matches!(result, Ok(CommandResult::Ok(Some(_)))),
            "result={result:?} messages={messages:?}"
        );

        assert_all_capability_hosts_are_present(&handle, &mut host);

        mod_api::dispatch_server_stopping(&mut host, true);

        {
            let state = handle.state();
            assert_eq!(
                state.plugins.state("sunrise-vault"),
                Some(&PluginState::Disabled)
            );
            assert_eq!(
                state.plugins.state(ESSENTIALS_NAME),
                Some(&PluginState::Disabled)
            );
            assert!(state.services.is_empty());
            assert_eq!(state.commands.command_count(), 0);
        }
    });

    assert!(registry.permission().is_none());
    assert!(registry.chat().is_none());
}

#[test]
fn essentials_falls_back_cleanly_when_vault_registry_service_is_absent() {
    let data_dir = TempDataDir::new("essentials-fallback");
    let bridge = BridgeMod::with_data_dir(data_dir.path());
    let handle = bridge.clone();
    let essentials = EssentialsPlugin::new();
    let service = essentials.service();
    {
        let mut state = handle.state();
        state.plugins.register(Box::new(essentials)).unwrap();
    }

    let lifecycle = host_lifecycle();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "sunrise-sdk-bridge",
        Box::new(bridge),
    )]
    .into();

    mod_api::testing::with_mods(mods, || {
        let mut host = FakeHost::new();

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
                state.plugins.state(ESSENTIALS_NAME),
                Some(&PluginState::Enabled)
            );
            assert!(state.booted);
            assert!(state.services.get::<VaultRegistry>().is_none());
            assert!(state.services.get::<EssentialsService>().is_some());
            assert_eq!(state.commands.command_count(), ESSENTIALS_COMMAND_COUNT);
        }

        let mut native_commands: Vec<mod_api::Answered<mod_api::CommandRegistration>> = Vec::new();
        mod_api::dispatch_register_commands(&mut host, &mut native_commands);
        mod_api::dispatch_player_logged_in(&mut host, 42, "Alex");
        assert_eq!(service.join_count(), 1);

        let (result, messages) = dispatch_through_bridge(
            &handle,
            &mut host,
            &CommandActor::console(),
            "/motd set Welcome to Sunrise",
        );
        assert!(
            matches!(result, Ok(CommandResult::Ok(Some(_)))),
            "result={result:?} messages={messages:?}"
        );

        assert!(service.deposit(42u128, 9000).is_ok());
        assert_eq!(service.balance(42u128), 9000);

        let (result, _) =
            dispatch_through_bridge(&handle, &mut host, &CommandActor::console(), "/vault");
        assert!(result.is_err());

        assert_all_capability_hosts_are_present(&handle, &mut host);

        mod_api::dispatch_server_stopping(&mut host, true);

        {
            let state = handle.state();
            assert_eq!(
                state.plugins.state(ESSENTIALS_NAME),
                Some(&PluginState::Disabled)
            );
            assert!(state.services.is_empty());
            assert_eq!(state.commands.command_count(), 0);
        }
    });
}
