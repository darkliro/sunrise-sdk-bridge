use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use mod_api::prelude::BlockStatesHost;

#[path = "support/native_host.rs"]
mod native_host;

use native_host::NativeHost;
use sunrise_coreprotect::sdk_plugin::PLUGIN_NAME as COREPROTECT_NAME;
use sunrise_coreprotect::{CoreProtectPlugin, CoreProtectService};
use sunrise_moderation::{
    ModerationService, PLUGIN_NAME as MODERATION_NAME, SunriseModerationPlugin,
};
use sunrise_perms::{PLUGIN_NAME as PERMS_NAME, PermsService, SunrisePermsPlugin};
use sunrise_plugin_sdk::actor::{CommandActor, VecMessageSink};
use sunrise_plugin_sdk::error::SdkResult;
use sunrise_plugin_sdk::manager::PluginState;
use sunrise_plugin_sdk::plugin::CommandResult;
use sunrise_plugin_sdk::server::ServerContext;
use sunrise_sdk_bridge::smod::{prepare_source_harness, validate_smod_directory};
use sunrise_sdk_bridge::{ActiveBridgeContext, BridgeMod};

static NEXT_TEMP_DATA_DIR: AtomicU64 = AtomicU64::new(0);

struct TempDataDir {
    path: PathBuf,
}

impl TempDataDir {
    fn new(tag: &str) -> Self {
        let unique = NEXT_TEMP_DATA_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sunrise-sdk-bridge-smod-e2e-{tag}-{}-{unique}",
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
    host: &mut NativeHost,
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

fn assert_booted(bridge: &BridgeMod, plugin_name: &str, expected_command_count: usize) {
    let state = bridge.state();
    assert!(state.booted, "bridge did not boot");
    assert_eq!(
        state.plugins.state(plugin_name),
        Some(&PluginState::Enabled),
        "plugin {plugin_name} was not enabled"
    );
    assert_eq!(
        state.commands.command_count(),
        expected_command_count,
        "unexpected command count for {plugin_name}"
    );
}

fn assert_clean_shutdown(bridge: &BridgeMod, plugin_name: &str) {
    let state = bridge.state();
    assert_eq!(
        state.plugins.state(plugin_name),
        Some(&PluginState::Disabled),
        "plugin {plugin_name} was not disabled"
    );
    assert!(state.services.is_empty(), "services leaked after shutdown");
    assert_eq!(state.commands.command_count(), 0, "commands leaked");
    assert_eq!(
        state.event_bus.listener_count(),
        0,
        "listeners leaked after shutdown"
    );
}

fn drive_boot(host: &mut NativeHost, lifecycle: &mod_api::LifecycleContext) {
    mod_api::dispatch_server_tick(
        host,
        lifecycle,
        mod_api::ServerTickPhase::ServerTickEnd {
            world_running: true,
        },
    );
}

fn register_bridge_plugin(
    bridge: &BridgeMod,
    plugin: Box<dyn sunrise_plugin_sdk::manager::Plugin>,
) {
    let mut state = bridge.state();
    state.plugins.register(plugin).expect("register plugin");
}

fn run_with_bridge(bridge: BridgeMod, body: impl FnOnce(&BridgeMod, &mut NativeHost)) {
    let handle = bridge.clone();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "sunrise-sdk-bridge",
        Box::new(bridge),
    )]
    .into();
    mod_api::testing::with_mods(mods, || {
        let mut host = NativeHost::new();
        body(&handle, &mut host);
    });
}

#[test]
fn perms_plugin_runs_through_bridge_and_persists_groups() {
    let data_dir = TempDataDir::new("perms");
    let bridge = BridgeMod::with_data_dir(data_dir.path());
    let plugin = SunrisePermsPlugin::new();
    let service = plugin.service();
    register_bridge_plugin(&bridge, Box::new(plugin));

    run_with_bridge(bridge, |handle, host| {
        let lifecycle = host_lifecycle();
        drive_boot(host, &lifecycle);
        assert_booted(handle, PERMS_NAME, 1);

        {
            let state = handle.state();
            let registered = state
                .services
                .get::<PermsService>()
                .expect("perms service registered");
            assert!(Arc::ptr_eq(&registered, &service));
        }

        let actor = CommandActor::console();
        let (result, messages) =
            dispatch_through_bridge(handle, host, &actor, "/lp creategroup vip 10");
        assert!(
            matches!(result, Ok(CommandResult::Ok(Some(_)))),
            "result={result:?} messages={messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|line| line.contains("Created group vip")),
            "messages={messages:?}"
        );

        let (result, messages) = dispatch_through_bridge(
            handle,
            host,
            &actor,
            "/lp group vip permission set sunrise.test true",
        );
        assert!(
            matches!(result, Ok(CommandResult::Ok(Some(_)))),
            "result={result:?} messages={messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|line| line.contains("Set sunrise.test to true")),
            "messages={messages:?}"
        );

        let vip = service.group_info("vip").expect("vip group exists");
        assert_eq!(vip.weight, 10);
        assert!(
            vip.permissions
                .iter()
                .any(|node| node.node == "sunrise.test" && node.value),
            "vip permissions={:?}",
            vip.permissions
        );

        let mut native_commands: Vec<mod_api::Answered<mod_api::CommandRegistration>> = Vec::new();
        mod_api::dispatch_register_commands(host, &mut native_commands);
        mod_api::dispatch_server_stopping(host, true);
        assert_clean_shutdown(handle, PERMS_NAME);
    });

    let state_path = data_dir.path().join(PERMS_NAME).join("state.json");
    let persisted = std::fs::read_to_string(&state_path).expect("read persisted perms state");
    assert!(persisted.contains("\"vip\""), "persisted={persisted}");
    assert!(persisted.contains("sunrise.test"), "persisted={persisted}");

    let reloaded_bridge = BridgeMod::with_data_dir(data_dir.path());
    let reloaded_plugin = SunrisePermsPlugin::new();
    let reloaded_service = reloaded_plugin.service();
    register_bridge_plugin(&reloaded_bridge, Box::new(reloaded_plugin));
    run_with_bridge(reloaded_bridge, |handle, host| {
        let lifecycle = host_lifecycle();
        drive_boot(host, &lifecycle);
        assert_booted(handle, PERMS_NAME, 1);
        let vip = reloaded_service
            .group_info("vip")
            .expect("vip group reloaded from disk");
        assert!(
            vip.permissions
                .iter()
                .any(|node| node.node == "sunrise.test" && node.value),
            "reloaded permissions={:?}",
            vip.permissions
        );
        mod_api::dispatch_server_stopping(host, true);
        assert_clean_shutdown(handle, PERMS_NAME);
    });
}

#[test]
fn moderation_plugin_runs_through_bridge_and_persists_history() {
    let data_dir = TempDataDir::new("moderation");
    let bridge = BridgeMod::with_data_dir(data_dir.path());
    let plugin = SunriseModerationPlugin::new();
    let service = plugin.service();
    register_bridge_plugin(&bridge, Box::new(plugin));

    run_with_bridge(bridge, |handle, host| {
        let lifecycle = host_lifecycle();
        drive_boot(host, &lifecycle);
        assert_booted(handle, MODERATION_NAME, 9);

        {
            let state = handle.state();
            let registered = state
                .services
                .get::<ModerationService>()
                .expect("moderation service registered");
            assert!(Arc::ptr_eq(&registered, &service));
        }

        let actor = CommandActor::console();
        let (result, messages) =
            dispatch_through_bridge(handle, host, &actor, "/ban Griefer griefing");
        assert!(
            matches!(result, Ok(CommandResult::Ok(_))),
            "result={result:?} messages={messages:?}"
        );
        assert!(service.is_banned("Griefer"));

        let (result, _) = dispatch_through_bridge(handle, host, &actor, "/mute Griefer spam");
        assert!(
            matches!(result, Ok(CommandResult::Ok(_))),
            "result={result:?}"
        );
        assert!(service.is_muted("Griefer"));

        let (result, _) = dispatch_through_bridge(handle, host, &actor, "/warn Griefer rude");
        assert!(
            matches!(result, Ok(CommandResult::Ok(_))),
            "result={result:?}"
        );

        let (result, messages) = dispatch_through_bridge(handle, host, &actor, "/history Griefer");
        assert!(
            matches!(result, Ok(CommandResult::Ok(_))),
            "result={result:?} messages={messages:?}"
        );
        let joined = messages.join("\n");
        assert!(joined.contains("3 entries"), "{joined}");
        assert!(joined.contains("warn"), "{joined}");
        assert_eq!(service.history("Griefer").len(), 3);

        mod_api::dispatch_server_stopping(host, true);
        assert_clean_shutdown(handle, MODERATION_NAME);
    });

    let state_path = data_dir.path().join(MODERATION_NAME).join("state.dat");
    let persisted = std::fs::read_to_string(&state_path).expect("read persisted moderation state");
    assert!(persisted.contains("Griefer"), "persisted={persisted}");
    assert!(persisted.contains("griefing"), "persisted={persisted}");
}

#[test]
fn coreprotect_plugin_boots_with_live_scheduler_and_logs_block_hooks() {
    let data_dir = TempDataDir::new("coreprotect");
    let plugin_dir = data_dir.path().join(COREPROTECT_NAME);
    std::fs::create_dir_all(&plugin_dir).expect("create coreprotect plugin dir");
    std::fs::write(
        plugin_dir.join("coreprotect.toml"),
        "[coreprotect]\nenabled = true\nbatch_ms = 10\n",
    )
    .expect("seed coreprotect.toml");

    let bridge = BridgeMod::with_data_dir(data_dir.path());
    register_bridge_plugin(&bridge, Box::new(CoreProtectPlugin::new()));

    run_with_bridge(bridge, |handle, host| {
        let lifecycle = host_lifecycle();
        drive_boot(host, &lifecycle);
        assert_booted(handle, COREPROTECT_NAME, 1);

        let service = {
            let state = handle.state();
            state
                .services
                .get::<CoreProtectService>()
                .expect("coreprotect service registered")
        };
        assert!(
            service.config().enabled,
            "coreprotect config was not read from the seeded file"
        );

        {
            let world = sunrise_plugin_sdk::identity::WorldId::new("minecraft:overworld")
                .expect("overworld world id");
            let mut state = handle.state();
            let mut ctx = ActiveBridgeContext::new(host, &mut state);
            let mut read_block = false;
            assert!(
                ctx.with_world(&world, &mut |view| {
                    let _ = view.get_block(sunrise_plugin_sdk::spatial::BlockPos::new(9, 64, 8));
                    read_block = true;
                }),
                "bridge with_world did not find the overworld level"
            );
            assert!(read_block, "with_world callback did not run");
        }

        let mut native_commands: Vec<mod_api::Answered<mod_api::CommandRegistration>> = Vec::new();
        mod_api::dispatch_register_commands(host, &mut native_commands);

        let stone = host
            .block_state_id("minecraft:stone")
            .expect("stone block state resolves");
        let air = host
            .block_state_id("minecraft:air")
            .expect("air block state resolves");

        let mut break_exp = None;
        let mut break_cancelled = false;
        mod_api::dispatch_break_block(
            host,
            [8, 64, 8],
            stone,
            &mut break_exp,
            &mut break_cancelled,
        );
        assert!(!break_cancelled, "block break hook was unexpectedly vetoed");

        let mut place_cancelled = false;
        mod_api::dispatch_entity_place(
            host,
            None,
            mod_api::BlockPos::new(9, 64, 8),
            stone,
            air,
            mod_api::Placement::Single,
            &mut place_cancelled,
        );
        assert!(!place_cancelled, "block place hook was unexpectedly vetoed");

        drive_boot(host, &lifecycle);
        drive_boot(host, &lifecycle);

        service.flush().expect("flush coreprotect pipeline");
        let stats = service.stats();
        assert!(stats.pushed >= 2, "stats={stats:?}");
        assert!(stats.written >= 2, "stats={stats:?}");
        assert_eq!(stats.dropped, 0, "stats={stats:?}");
        assert_eq!(stats.failed_batches, 0, "stats={stats:?}");

        let (result, messages) =
            dispatch_through_bridge(handle, host, &CommandActor::console(), "/co status");
        assert!(
            matches!(result, Ok(CommandResult::Ok(_))),
            "result={result:?} messages={messages:?}"
        );
        let joined = messages.join("\n");
        assert!(joined.contains("CoreProtect status"), "{joined}");
        assert!(joined.contains("database:"), "{joined}");

        assert!(
            service.database().is_file(),
            "coreprotect database {} was not created",
            service.database().display()
        );

        mod_api::dispatch_server_stopping(host, true);
        assert_clean_shutdown(handle, COREPROTECT_NAME);
    });

    assert!(
        data_dir
            .path()
            .join(COREPROTECT_NAME)
            .join("coreprotect.db")
            .is_file(),
        "coreprotect database did not persist in the plugin data dir"
    );
}

#[test]
fn smod_loader_validates_perms_directory_and_prepares_source_harness() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let perms_dir = repo_root
        .join("../sunrise-perms")
        .canonicalize()
        .expect("resolve sunrise-perms directory");

    let report = validate_smod_directory(&perms_dir);
    assert!(
        report.is_valid(),
        "sunrise-perms .smod validation failed: {:?}",
        report.diagnostics()
    );
    let manifest = report.manifest.clone().expect("validated manifest");
    assert_eq!(manifest.id, "sunrise_perms");
    assert_eq!(manifest.name, "sunrise-perms");
    assert_eq!(manifest.version, "0.1.0");
    assert_eq!(manifest.api, "0.2");
    assert_eq!(manifest.side, "server");
    assert_eq!(manifest.native.game, "26.3");

    let out_dir = TempDataDir::new("smod-harness");
    let plan = prepare_source_harness(&perms_dir, "SunrisePermsPlugin", out_dir.path())
        .expect("prepare source harness for sunrise-perms");
    assert_eq!(plan.package_name, "sunrise-perms");
    assert_eq!(plan.crate_ident, "sunrise_perms");
    assert_eq!(plan.plugin_type, "SunrisePermsPlugin");
    assert_eq!(plan.source_dir, perms_dir);
    assert_eq!(plan.manifest, manifest);
    assert_eq!(plan.harness_manifest, out_dir.path().join("Cargo.toml"));
    assert_eq!(
        plan.harness_main,
        out_dir.path().join("src").join("main.rs")
    );
    assert_eq!(plan.generated_files.len(), 2);

    let cargo_toml =
        std::fs::read_to_string(&plan.harness_manifest).expect("read harness manifest");
    assert!(cargo_toml.contains("name = \"sunrise-sdk-bridge-source-harness\""));
    assert!(cargo_toml.contains("sunrise_perms = { package = \"sunrise-perms\""));
    assert!(cargo_toml.contains("sunrise-sdk-bridge = { path = "));
    assert!(cargo_toml.contains("sunrise-mod-api = { path = "));

    let main_rs = std::fs::read_to_string(&plan.harness_main).expect("read harness main");
    assert!(main_rs.contains("use sunrise_perms::SunrisePermsPlugin as PluginType;"));
    assert!(main_rs.contains("const PLUGIN_ID: &str = \"sunrise_perms\";"));
    assert!(main_rs.contains("BridgeMod::with_data_dir"));
    assert!(main_rs.contains("mod_api::dispatch_server_tick"));
    assert!(main_rs.contains("mod_api::dispatch_server_stopping"));
}
