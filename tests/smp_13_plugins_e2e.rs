use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use mod_api::PermissionLevel;
use mod_api::prelude::BlockStatesHost;

#[path = "support/native_host.rs"]
mod native_host;

use native_host::NativeHost;
use sunrise_chunky::ChunkyPlugin;
use sunrise_chunky::sdk_plugin::PLUGIN_NAME as CHUNKY_NAME;
use sunrise_claims::ClaimsPlugin;
use sunrise_coreprotect::sdk_plugin::PLUGIN_NAME as COREPROTECT_NAME;
use sunrise_coreprotect::{CoreProtectPlugin, CoreProtectService};
use sunrise_essentials::EssentialsPlugin;
use sunrise_menus::MenusPlugin;
use sunrise_moderation::{
    ModerationService, PLUGIN_NAME as MODERATION_NAME, SunriseModerationPlugin,
    WARN_PERMISSION as MODERATION_WARN_PERMISSION,
};
use sunrise_multiverse::MultiversePlugin;
use sunrise_papi::PapiPlugin;
use sunrise_perms::{PLUGIN_NAME as PERMS_NAME, PermsService, SunrisePermsPlugin};
use sunrise_plugin_sdk::actor::{CommandActor, VecMessageSink};
use sunrise_plugin_sdk::error::SdkResult;
use sunrise_plugin_sdk::identity::PlayerId;
use sunrise_plugin_sdk::manager::PluginState;
use sunrise_plugin_sdk::permission::Tristate;
use sunrise_plugin_sdk::plugin::CommandResult;
use sunrise_sdk_bridge::{ActiveBridgeContext, BridgeMod};
use sunrise_tab::TabPlugin;
use sunrise_vault::VaultPlugin;
use sunrise_worldedit::WorldEditPlugin;
use sunrise_worldedit::sdk_plugin::PLUGIN_NAME as WORLDEDIT_NAME;
use sunrise_worldguard::WorldGuardPlugin;
use sunrise_worldguard::sdk_plugin::PLUGIN_NAME as WORLDGUARD_NAME;

const SMP_PLUGINS: [&str; 12] = [
    WORLDEDIT_NAME,
    WORLDGUARD_NAME,
    "sunrise-claims",
    "sunrise-tab",
    "sunrise-multiverse",
    "sunrise-menus",
    "sunrise-papi",
    CHUNKY_NAME,
    PERMS_NAME,
    "sunrise-vault",
    MODERATION_NAME,
    COREPROTECT_NAME,
];

const ESSENTIALS_COMPAT_PLUGINS: [&str; 11] = [
    WORLDEDIT_NAME,
    WORLDGUARD_NAME,
    "sunrise-claims",
    "sunrise-tab",
    "sunrise-multiverse",
    "sunrise-menus",
    "sunrise-papi",
    CHUNKY_NAME,
    PERMS_NAME,
    "sunrise-essentials",
    COREPROTECT_NAME,
];

const SOAK_TICKS: usize = 20;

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

fn register_plugin(bridge: &BridgeMod, plugin: Box<dyn sunrise_plugin_sdk::manager::Plugin>) {
    let mut state = bridge.state();
    state.plugins.register(plugin).expect("register plugin");
    assert_eq!(
        state.plugins.enabled_plugins().len(),
        0,
        "registering must not auto-enable plugins"
    );
}

fn run_exported_as_player(
    host: &mut NativeHost,
    root: &str,
    literals: &[&str],
    player: mod_api::PlayerRef,
) -> Result<i32, String> {
    let body = host
        .player_body(player)
        .expect("exported command player has a body");
    let mut registrations: Vec<mod_api::Answered<mod_api::CommandRegistration>> = Vec::new();
    mod_api::dispatch_register_commands(host, &mut registrations);
    for answered in registrations {
        let (command, executor) = mod_api::__private::split_command_registration(answered.answer);
        let candidate = command
            .usage
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .trim_start_matches('/');
        if candidate != root {
            continue;
        }
        let invocation = mod_api::CommandInvocation::new(
            literals.iter().map(|part| (*part).to_owned()).collect(),
            Vec::new(),
            mod_api::DimensionKey::OVERWORLD,
            [0.0, 0.0, 0.0],
            [0.0, 0.0],
        )
        .with_player(body);
        let source = mod_api::CommandSource::Player {
            player,
            permission: PermissionLevel::All,
        };
        return executor(host, &source, &invocation).map_err(|error| format!("{error:?}"));
    }
    panic!("command /{root} not exported to native");
}

fn percentile(sorted: &[f64], percent: usize) -> f64 {
    let index = (sorted.len() * percent).div_ceil(100).saturating_sub(1);
    sorted[index.min(sorted.len() - 1)]
}

#[test]
fn smp_all_in_one_plugins_boot_interop_and_survive_20_tick_soak() {
    let data_dir = TempDataDir::new("smp-13-plugins");
    let coreprotect_dir = data_dir.path().join(COREPROTECT_NAME);
    std::fs::create_dir_all(&coreprotect_dir).expect("create coreprotect plugin dir");
    std::fs::write(
        coreprotect_dir.join("coreprotect.toml"),
        "[coreprotect]\nenabled = true\nbatch_ms = 10\n",
    )
    .expect("seed coreprotect.toml");

    let bridge = BridgeMod::with_data_dir(data_dir.path());

    let vault = VaultPlugin::new();
    let moderation = SunriseModerationPlugin::new();
    let moderation_service = moderation.service();
    let perms = SunrisePermsPlugin::new();
    let perms_service = perms.service();

    register_plugin(&bridge, Box::new(WorldEditPlugin::new()));
    register_plugin(&bridge, Box::new(WorldGuardPlugin::new()));
    register_plugin(&bridge, Box::new(ClaimsPlugin::new()));
    register_plugin(
        &bridge,
        Box::new(TabPlugin::new().expect("tab plugin config")),
    );
    register_plugin(&bridge, Box::new(MultiversePlugin::new()));
    register_plugin(&bridge, Box::new(MenusPlugin::new()));
    register_plugin(&bridge, Box::new(PapiPlugin::new()));
    register_plugin(&bridge, Box::new(ChunkyPlugin::new()));
    register_plugin(&bridge, Box::new(perms));
    register_plugin(&bridge, Box::new(vault));
    register_plugin(&bridge, Box::new(moderation));
    register_plugin(&bridge, Box::new(CoreProtectPlugin::new()));

    let handle = bridge.clone();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "sunrise-sdk-bridge",
        Box::new(bridge),
    )]
    .into();

    mod_api::testing::with_mods(mods, || {
        let lifecycle = host_lifecycle();
        let mut host = NativeHost::new();
        let ada_uuid = 0x0c0c_0000_0000_0000_0000_0000_0000_0001u128;
        let ada = host.join_player(ada_uuid, 501, "Ada", 0);
        let bob = host.join_player(0x0c0c_0000_0000_0000_0000_0000_0000_0002u128, 502, "Bob", 0);
        host.set_acting_player(Some(ada_uuid));

        mod_api::dispatch_server_tick(
            &mut host,
            &lifecycle,
            mod_api::ServerTickPhase::ServerTickEnd {
                world_running: true,
            },
        );

        {
            let state = handle.state();
            assert!(state.booted, "bridge did not boot");
            let mut failed = Vec::new();
            for name in SMP_PLUGINS {
                let plugin_state = state.plugins.state(name);
                if plugin_state != Some(&PluginState::Enabled) {
                    failed.push((name, plugin_state.cloned()));
                }
            }
            assert!(
                failed.is_empty(),
                "expected all 12 non-conflicting SMP plugins enabled, failures: {failed:?}"
            );
            let registered = state
                .services
                .get::<PermsService>()
                .expect("perms service registered");
            assert!(Arc::ptr_eq(&registered, &perms_service));
            assert!(state.services.get::<CoreProtectService>().is_some());
            assert!(state.services.get::<ModerationService>().is_some());
        }

        assert_eq!(handle.reentrant_drops(), 0, "boot dropped hooks");
        handle.set_permission_delegate(perms_service.clone());

        mod_api::dispatch_player_logged_in(&mut host, ada_uuid, "Ada");
        mod_api::dispatch_player_logged_in(&mut host, bob.uuid(), "Bob");

        let denied_before =
            run_exported_as_player(&mut host, "warn", &["warn", "Bob", "soak", "check"], ada);
        assert!(
            denied_before.is_err(),
            "non-op Ada without a granted node must be denied: {denied_before:?}"
        );

        let console = CommandActor::console();
        for line in [
            "/lp creategroup vip 10".to_owned(),
            format!("/lp group vip permission set {MODERATION_WARN_PERMISSION} true"),
            "/lp user Ada parent add vip".to_owned(),
        ] {
            let (result, messages) = dispatch_through_bridge(&handle, &mut host, &console, &line);
            assert!(
                matches!(result, Ok(CommandResult::Ok(Some(_)))),
                "line={line} result={result:?} messages={messages:?}"
            );
        }

        assert_eq!(
            perms_service.check(PlayerId::new(ada_uuid), MODERATION_WARN_PERMISSION, None),
            Tristate::True,
            "PermsService must resolve Ada's vip grant"
        );

        let allowed =
            run_exported_as_player(&mut host, "warn", &["warn", "Bob", "soak", "check"], ada);
        assert!(
            allowed.is_ok(),
            "non-op Ada granted via PermsService delegate must succeed: {allowed:?}"
        );
        assert!(
            !moderation_service.history("Bob").is_empty(),
            "warn handler must run after delegated permission grant"
        );

        let denied_other =
            run_exported_as_player(&mut host, "ban", &["ban", "Bob", "not", "allowed"], ada);
        assert!(
            denied_other.is_err(),
            "non-op Ada without sunrise.mod.ban must be denied: {denied_other:?}"
        );

        let stone = host
            .block_state_id("minecraft:stone")
            .expect("stone block state resolves");
        let air = host
            .block_state_id("minecraft:air")
            .expect("air block state resolves");

        let mut mspt_samples = Vec::with_capacity(SOAK_TICKS);
        for tick in 0..SOAK_TICKS {
            let started = Instant::now();
            let x = (tick as i32) * 2 + 8;
            let break_pos = [x, 64, 8];
            let place_pos = [x + 1, 64, 8];
            let mut break_exp = None;
            let mut break_cancelled = false;
            mod_api::dispatch_break_block(
                &mut host,
                break_pos,
                stone,
                &mut break_exp,
                &mut break_cancelled,
            );
            assert!(!break_cancelled, "block break vetoed on tick {tick}");
            let mut place_cancelled = false;
            let ada_entity = host.player_body(ada).expect("Ada has a body").entity();
            mod_api::dispatch_entity_place(
                &mut host,
                Some(ada_entity),
                mod_api::BlockPos::new(place_pos[0], place_pos[1], place_pos[2]),
                stone,
                air,
                mod_api::Placement::Single,
                &mut place_cancelled,
            );
            assert!(!place_cancelled, "block place vetoed on tick {tick}");

            let mut move_cancelled = false;
            mod_api::dispatch_player_move(
                &mut host,
                ada_uuid,
                [0.0, 64.0, 0.0],
                [0.0, 0.0],
                [tick as f64 * 0.5, 64.0, 0.0],
                [0.0, 0.0],
                &mut move_cancelled,
            );
            assert!(!move_cancelled, "player move vetoed on tick {tick}");

            let (result, messages) = dispatch_through_bridge(
                &handle,
                &mut host,
                &console,
                "/lp check Ada sunrise.mod.warn",
            );
            assert!(
                matches!(result, Ok(CommandResult::Ok(Some(_)))),
                "tick={tick} result={result:?} messages={messages:?}"
            );

            mod_api::dispatch_server_tick(
                &mut host,
                &lifecycle,
                mod_api::ServerTickPhase::ServerTickStart {
                    world_running: true,
                },
            );
            mod_api::dispatch_server_tick(
                &mut host,
                &lifecycle,
                mod_api::ServerTickPhase::ServerTickEnd {
                    world_running: true,
                },
            );
            mspt_samples.push(started.elapsed().as_secs_f64() * 1000.0);
        }

        let mut sorted = mspt_samples.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let p50 = percentile(&sorted, 50);
        let p99 = percentile(&sorted, 99);
        let max = *sorted.last().expect("soak samples");
        assert!(
            sorted
                .iter()
                .all(|sample| sample.is_finite() && *sample >= 0.0)
        );
        assert!(max < 2_000.0, "unexpected stall: max={max:.3} ms");
        assert_eq!(handle.reentrant_drops(), 0, "soak dropped events");
        println!(
            "SMP13_SOAK ticks={SOAK_TICKS} p50_ms={p50:.4} p99_ms={p99:.4} max_ms={max:.4} dropped=0"
        );

        {
            let state = handle.state();
            let coreprotect = state
                .services
                .get::<CoreProtectService>()
                .expect("coreprotect service still registered");
            coreprotect.flush().expect("flush coreprotect soak logs");
            let stats = coreprotect.stats();
            assert_eq!(stats.dropped, 0, "coreprotect dropped logs: {stats:?}");
        }

        mod_api::dispatch_server_stopping(&mut host, true);

        {
            let state = handle.state();
            let mut still_enabled = Vec::new();
            for name in SMP_PLUGINS {
                if state.plugins.state(name) != Some(&PluginState::Disabled) {
                    still_enabled.push((name, state.plugins.state(name).cloned()));
                }
            }
            assert!(
                still_enabled.is_empty(),
                "all 12 SMP plugins must disable cleanly: {still_enabled:?}"
            );
        }
        assert_eq!(handle.reentrant_drops(), 0, "shutdown dropped hooks");
    });
}

fn seed_coreprotect(data_dir: &TempDataDir) {
    let coreprotect_dir = data_dir.path().join(COREPROTECT_NAME);
    std::fs::create_dir_all(&coreprotect_dir).expect("create coreprotect plugin dir");
    std::fs::write(
        coreprotect_dir.join("coreprotect.toml"),
        "[coreprotect]\nenabled = true\nbatch_ms = 10\n",
    )
    .expect("seed coreprotect.toml");
}

#[test]
fn essentials_boots_cleanly_alongside_the_non_conflicting_plugins() {
    let data_dir = TempDataDir::new("smp-essentials-compat");
    seed_coreprotect(&data_dir);
    let bridge = BridgeMod::with_data_dir(data_dir.path());

    register_plugin(&bridge, Box::new(WorldEditPlugin::new()));
    register_plugin(&bridge, Box::new(WorldGuardPlugin::new()));
    register_plugin(&bridge, Box::new(ClaimsPlugin::new()));
    register_plugin(
        &bridge,
        Box::new(TabPlugin::new().expect("tab plugin config")),
    );
    register_plugin(&bridge, Box::new(MultiversePlugin::new()));
    register_plugin(&bridge, Box::new(MenusPlugin::new()));
    register_plugin(&bridge, Box::new(PapiPlugin::new()));
    register_plugin(&bridge, Box::new(ChunkyPlugin::new()));
    register_plugin(&bridge, Box::new(SunrisePermsPlugin::new()));
    register_plugin(&bridge, Box::new(EssentialsPlugin::new()));
    register_plugin(&bridge, Box::new(CoreProtectPlugin::new()));

    let handle = bridge.clone();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "sunrise-sdk-bridge",
        Box::new(bridge),
    )]
    .into();
    mod_api::testing::with_mods(mods, || {
        let lifecycle = host_lifecycle();
        let mut host = NativeHost::new();
        mod_api::dispatch_server_tick(
            &mut host,
            &lifecycle,
            mod_api::ServerTickPhase::ServerTickEnd {
                world_running: true,
            },
        );
        {
            let state = handle.state();
            let mut failed = Vec::new();
            for name in ESSENTIALS_COMPAT_PLUGINS {
                let plugin_state = state.plugins.state(name);
                if plugin_state != Some(&PluginState::Enabled) {
                    failed.push((name, plugin_state.cloned()));
                }
            }
            assert!(
                failed.is_empty(),
                "expected all 11 essentials-compatible plugins enabled, failures: {failed:?}"
            );
        }
        assert_eq!(handle.reentrant_drops(), 0);
        mod_api::dispatch_server_stopping(&mut host, true);
        {
            let state = handle.state();
            for name in ESSENTIALS_COMPAT_PLUGINS {
                assert_eq!(
                    state.plugins.state(name),
                    Some(&PluginState::Disabled),
                    "{name} was not disabled"
                );
            }
        }
    });
}

#[test]
fn essentials_and_moderation_conflict_on_mute_and_kick_ownership() {
    // Ecosystem finding: essentials and moderation overlap on /tempban, /unban, /mute, /unmute and /kick.
    let data_dir = TempDataDir::new("smp-essentials-moderation-conflict");
    seed_coreprotect(&data_dir);
    let bridge = BridgeMod::with_data_dir(data_dir.path());
    register_plugin(&bridge, Box::new(SunriseModerationPlugin::new()));
    register_plugin(&bridge, Box::new(EssentialsPlugin::new()));

    let handle = bridge.clone();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "sunrise-sdk-bridge",
        Box::new(bridge),
    )]
    .into();
    mod_api::testing::with_mods(mods, || {
        let lifecycle = host_lifecycle();
        let mut host = NativeHost::new();
        mod_api::dispatch_server_tick(
            &mut host,
            &lifecycle,
            mod_api::ServerTickPhase::ServerTickEnd {
                world_running: true,
            },
        );
        let state = handle.state();
        let essentials = state.plugins.state("sunrise-essentials").cloned();
        let moderation = state.plugins.state(MODERATION_NAME).cloned();
        let failed = [&essentials, &moderation]
            .into_iter()
            .find_map(|plugin_state| match plugin_state {
                Some(PluginState::Failed(reason)) => Some(reason.clone()),
                _ => None,
            })
            .expect("one plugin must fail on the duplicate command ownership");
        let conflicts = [
            "ban",
            "tempban",
            "unban",
            "banip",
            "tempbanip",
            "unbanip",
            "mute",
            "tempmute",
            "unmute",
            "kick",
        ];
        assert!(
            conflicts.iter().any(|command| {
                failed.contains(&format!(
                    "command '{command}' is already owned by plugin 'sunrise-essentials'"
                )) || failed.contains(&format!(
                    "command '{command}' is already owned by plugin 'sunrise-moderation'"
                ))
            }),
            "unexpected conflict error: {failed}"
        );
        let enabled_count = [&essentials, &moderation]
            .into_iter()
            .filter(|plugin_state| matches!(plugin_state, Some(PluginState::Enabled)))
            .count();
        assert_eq!(
            enabled_count, 1,
            "exactly one of essentials/moderation must stay enabled: essentials={essentials:?} moderation={moderation:?}"
        );
        drop(state);
        mod_api::dispatch_server_stopping(&mut host, true);
    });
}
