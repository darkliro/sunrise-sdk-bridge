use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use mod_api::prelude::BlockStatesHost;

#[path = "support/native_host.rs"]
mod native_host;

use native_host::NativeHost;
use sunrise_anticheat::SunriseAnticheatPlugin;
use sunrise_backpacks::SunriseBackpacksPlugin;
use sunrise_backups::SunriseBackupsPlugin;
use sunrise_banitem::SunriseBanitemPlugin;
use sunrise_chat::SunriseChatPlugin;
use sunrise_chestshop::SunriseChestShopPlugin;
use sunrise_chunkloaders::ChunkLoadersPlugin;
use sunrise_chunky::ChunkyPlugin;
use sunrise_clans::SunriseClansPlugin;
use sunrise_clearlag::ClearLagPlugin;
use sunrise_combatlog::CombatLogPlugin;
use sunrise_coreprotect::{CoreProtectPlugin, CoreProtectService};
use sunrise_crates::SunriseCratesPlugin;
use sunrise_customitems::SunriseCustomItemsPlugin;
use sunrise_discord::SunriseDiscordPlugin;
use sunrise_essentials::EssentialsPlugin;
use sunrise_friends::SunriseFriendsPlugin;
use sunrise_graves::SunriseGravesPlugin;
use sunrise_holograms::SunriseHologramsPlugin;
use sunrise_jobs::SunriseJobsPlugin;
use sunrise_mail::SunriseMailPlugin;
use sunrise_market::SunriseMarketPlugin;
use sunrise_menus::MenusPlugin;
use sunrise_miningworlds::MiningWorldsPlugin;
use sunrise_moderation::{ModerationService, SunriseModerationPlugin};
use sunrise_multiverse::MultiversePlugin;
use sunrise_npcs::SunriseNpcsPlugin;
use sunrise_papi::PapiPlugin;
use sunrise_papi::sdk_plugin::PapiService;
use sunrise_perms::{PermsService, SunrisePermsPlugin};
use sunrise_plugin_sdk::actor::{CommandActor, VecMessageSink};
use sunrise_plugin_sdk::identity::{PlayerId, PlayerRef};
use sunrise_plugin_sdk::manager::PluginState;
use sunrise_plugin_sdk::ops::{FaultKind, PluginHealth};
use sunrise_quests::SunriseQuestsPlugin;
use sunrise_rtp::SunriseRtpPlugin;
use sunrise_sdk_bridge::{ActiveBridgeContext, BridgeMod, CommandConflict, CommandConflictPolicy};
use sunrise_skills::SunriseSkillsPlugin;
use sunrise_sleep::SunriseSleepPlugin;
use sunrise_spark::SparkPlugin;
use sunrise_tab::TabPlugin;
use sunrise_tickets::SunriseTicketsPlugin;
use sunrise_vault::{VaultPlugin, VaultRegistry};
use sunrise_voting::{SecretKey, SunriseVotingPlugin};
use sunrise_watchtower::WatchtowerPlugin;
use sunrise_webmap::SunriseWebmapPlugin;
use sunrise_worldedit::WorldEditPlugin;
use sunrise_worldguard::WorldGuardPlugin;

const ALL_PLUGINS: [&str; 43] = [
    "sunrise-coreprotect",
    "sunrise-worldedit",
    "sunrise-worldguard",
    "sunrise-essentials",
    "sunrise-vault",
    "sunrise-claims",
    "sunrise-tab",
    "sunrise-multiverse",
    "sunrise-menus",
    "sunrise-papi",
    "sunrise-chunky",
    "sunrise-perms",
    "sunrise-moderation",
    "sunrise-spark",
    "sunrise-chunkloaders",
    "sunrise-banitem",
    "sunrise-clearlag",
    "sunrise-backups",
    "sunrise-chat",
    "sunrise-watchtower",
    "sunrise-market",
    "sunrise-combatlog",
    "sunrise-miningworlds",
    "sunrise-discord",
    "sunrise-clans",
    "sunrise-friends",
    "sunrise-mail",
    "sunrise-voting",
    "sunrise-skills",
    "sunrise-jobs",
    "sunrise-crates",
    "sunrise-quests",
    "sunrise-chestshop",
    "sunrise-rtp",
    "sunrise-graves",
    "sunrise-backpacks",
    "sunrise-sleep",
    "sunrise-holograms",
    "sunrise-npcs",
    "sunrise-tickets",
    "sunrise-webmap",
    "sunrise-anticheat",
    "sunrise-customitems",
];

const SOAK_TICKS: usize = 220;
const RESTART_TICKS: usize = 20;

const CONSOLE_COMMANDS: [&str; 10] = [
    "/bal",
    "/help",
    "/cl",
    "/vault status",
    "/papi",
    "/co status",
    "/lp check Ada sunrise.test",
    "/webmap status",
    "/ah listings",
    "/chunky progress",
];

const PLAYER_COMMANDS: [&str; 3] = ["/bal", "/ch global", "/cl"];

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

struct PluginHandles {
    vault_registry: Arc<VaultRegistry>,
    perms_service: Arc<PermsService>,
    papi_service: Arc<PapiService>,
    moderation_service: Arc<ModerationService>,
}

struct RuntimeReport {
    enabled: usize,
    conflicts: Vec<CommandConflict>,
    command_count: usize,
    ticks: usize,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    max_ms: f64,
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
) -> (
    sunrise_plugin_sdk::error::SdkResult<sunrise_plugin_sdk::plugin::CommandResult>,
    Vec<String>,
) {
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

fn register_all_plugins(bridge: &BridgeMod) -> PluginHandles {
    register_plugin(bridge, Box::new(CoreProtectPlugin::new()));
    register_plugin(bridge, Box::new(WorldEditPlugin::new()));
    register_plugin(bridge, Box::new(WorldGuardPlugin::new()));
    register_plugin(bridge, Box::new(EssentialsPlugin::new()));

    let vault = VaultPlugin::new();
    let vault_registry = vault.registry();
    register_plugin(bridge, Box::new(vault));

    register_plugin(bridge, Box::new(sunrise_claims::ClaimsPlugin::new()));
    register_plugin(
        bridge,
        Box::new(TabPlugin::new().expect("tab plugin config")),
    );
    register_plugin(bridge, Box::new(MultiversePlugin::new()));
    register_plugin(bridge, Box::new(MenusPlugin::new()));

    let papi = PapiPlugin::new();
    let papi_service = papi.service();
    register_plugin(bridge, Box::new(papi));

    register_plugin(bridge, Box::new(ChunkyPlugin::new()));

    let perms = SunrisePermsPlugin::new();
    let perms_service = perms.service();
    register_plugin(bridge, Box::new(perms));

    let moderation = SunriseModerationPlugin::new();
    let moderation_service = moderation.service();
    register_plugin(bridge, Box::new(moderation));

    register_plugin(bridge, Box::new(SparkPlugin::new()));
    register_plugin(bridge, Box::new(ChunkLoadersPlugin::new()));
    register_plugin(bridge, Box::new(SunriseBanitemPlugin::new()));
    register_plugin(bridge, Box::new(ClearLagPlugin::new()));
    register_plugin(bridge, Box::new(SunriseBackupsPlugin::new()));
    register_plugin(bridge, Box::new(SunriseChatPlugin::new()));
    register_plugin(bridge, Box::new(WatchtowerPlugin::new()));
    register_plugin(bridge, Box::new(SunriseMarketPlugin::new()));
    register_plugin(bridge, Box::new(CombatLogPlugin::new()));
    register_plugin(bridge, Box::new(MiningWorldsPlugin::new()));
    register_plugin(bridge, Box::new(SunriseDiscordPlugin::new()));
    register_plugin(bridge, Box::new(SunriseClansPlugin::new()));
    register_plugin(bridge, Box::new(SunriseFriendsPlugin::new()));
    register_plugin(bridge, Box::new(SunriseMailPlugin::new()));
    let secret = SecretKey::from_bytes(vec![0x43; 32]).expect("valid voting secret");
    register_plugin(bridge, Box::new(SunriseVotingPlugin::new(secret)));
    register_plugin(bridge, Box::new(SunriseSkillsPlugin::new()));
    register_plugin(bridge, Box::new(SunriseJobsPlugin::new()));
    register_plugin(bridge, Box::new(SunriseCratesPlugin::new()));
    register_plugin(bridge, Box::new(SunriseQuestsPlugin::new()));
    register_plugin(bridge, Box::new(SunriseChestShopPlugin::new()));
    register_plugin(bridge, Box::new(SunriseRtpPlugin::new()));
    register_plugin(bridge, Box::new(SunriseGravesPlugin::new()));
    register_plugin(bridge, Box::new(SunriseBackpacksPlugin::new()));
    register_plugin(bridge, Box::new(SunriseSleepPlugin::new()));
    register_plugin(bridge, Box::new(SunriseHologramsPlugin::new()));
    register_plugin(bridge, Box::new(SunriseNpcsPlugin::new()));
    register_plugin(bridge, Box::new(SunriseTicketsPlugin::new()));
    register_plugin(bridge, Box::new(SunriseWebmapPlugin::new()));
    register_plugin(bridge, Box::new(SunriseAnticheatPlugin::new()));
    register_plugin(bridge, Box::new(SunriseCustomItemsPlugin::new()));

    PluginHandles {
        vault_registry,
        perms_service,
        papi_service,
        moderation_service,
    }
}

fn seed_coreprotect(data_dir: &Path) {
    let coreprotect_dir = data_dir.join("sunrise-coreprotect");
    std::fs::create_dir_all(&coreprotect_dir).expect("create coreprotect plugin dir");
    std::fs::write(
        coreprotect_dir.join("coreprotect.toml"),
        "[coreprotect]\nenabled = true\nbatch_ms = 10\n",
    )
    .expect("seed coreprotect.toml");
}

fn percentile(sorted: &[f64], percent: usize) -> f64 {
    let index = (sorted.len() * percent).div_ceil(100).saturating_sub(1);
    sorted[index.min(sorted.len() - 1)]
}

fn run_runtime(data_dir: &Path, ticks: usize, graceful_stop: bool) -> RuntimeReport {
    let bridge = BridgeMod::with_data_dir(data_dir);
    bridge
        .state()
        .set_command_conflict_policy(CommandConflictPolicy::SkipDuplicates);
    let handles = register_all_plugins(&bridge);
    let handle = bridge.clone();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "sunrise-sdk-bridge",
        Box::new(bridge),
    )]
    .into();

    let report = mod_api::testing::with_mods(mods, || {
        let lifecycle = host_lifecycle();
        let mut host = NativeHost::new();
        let ada_uuid = 0x0c0c_0000_0000_0000_0000_0000_0000_0001u128;
        let bob_uuid = 0x0c0c_0000_0000_0000_0000_0000_0000_0002u128;
        let ada = host.join_player(ada_uuid, 501, "Ada", 0);
        let _bob = host.join_player(bob_uuid, 502, "Bob", 0);
        host.set_acting_player(Some(ada_uuid));

        mod_api::dispatch_server_tick(
            &mut host,
            &lifecycle,
            mod_api::ServerTickPhase::ServerTickEnd {
                world_running: true,
            },
        );

        let (enabled, conflicts, command_count) = {
            let state = handle.state();
            assert!(state.booted, "bridge did not boot");
            let mut failed = Vec::new();
            for name in ALL_PLUGINS {
                if state.plugins.state(name) != Some(&PluginState::Enabled) {
                    failed.push((name, state.plugins.state(name).cloned()));
                }
            }
            assert!(
                failed.is_empty(),
                "all 43 plugins must enable together; failures: {failed:?}"
            );
            let vault = state
                .services
                .get::<VaultRegistry>()
                .expect("vault registry service registered");
            assert!(Arc::ptr_eq(&vault, &handles.vault_registry));
            let perms = state
                .services
                .get::<PermsService>()
                .expect("perms service registered");
            assert!(Arc::ptr_eq(&perms, &handles.perms_service));
            let papi = state
                .services
                .get::<PapiService>()
                .expect("papi service registered");
            assert!(Arc::ptr_eq(&papi, &handles.papi_service));
            let moderation = state
                .services
                .get::<ModerationService>()
                .expect("moderation service registered");
            assert!(Arc::ptr_eq(&moderation, &handles.moderation_service));
            assert!(
                state.services.get::<CoreProtectService>().is_some(),
                "coreprotect service registered"
            );
            let enabled = ALL_PLUGINS
                .iter()
                .filter(|name| state.plugins.state(name) == Some(&PluginState::Enabled))
                .count();
            (
                enabled,
                state.command_conflicts().to_vec(),
                state.commands.command_count(),
            )
        };
        assert_eq!(handle.reentrant_drops(), 0, "boot dropped hooks");

        mod_api::dispatch_player_logged_in(&mut host, ada_uuid, "Ada");
        mod_api::dispatch_player_logged_in(&mut host, bob_uuid, "Bob");

        let stone = host
            .block_state_id("minecraft:stone")
            .expect("stone block state resolves");
        let air = host
            .block_state_id("minecraft:air")
            .expect("air block state resolves");
        let ada_entity = host.player_body(ada).expect("Ada has a body").entity();
        let console = CommandActor::console();
        let player_actor =
            CommandActor::player(PlayerRef::new(PlayerId::new(ada_uuid), "Ada"), None);

        let mut samples = Vec::with_capacity(ticks);
        for tick in 0..ticks {
            let started = Instant::now();

            if tick == ticks / 2 {
                let charlie_uuid = 0x0c0c_0000_0000_0000_0000_0000_0000_0003u128;
                let _charlie = host.join_player(charlie_uuid, 503, "Charlie", 0);
                mod_api::dispatch_player_logged_in(&mut host, charlie_uuid, "Charlie");
            }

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
            let mut place_cancelled = false;
            mod_api::dispatch_entity_place(
                &mut host,
                Some(ada_entity),
                mod_api::BlockPos::new(place_pos[0], place_pos[1], place_pos[2]),
                stone,
                air,
                mod_api::Placement::Single,
                &mut place_cancelled,
            );

            let mut move_cancelled = false;
            mod_api::dispatch_player_move(
                &mut host,
                ada_uuid,
                [0.0, 64.0, 0.0],
                [0.0, 0.0],
                [tick as f64 * 0.5, 64.0, 8.0],
                [0.0, 0.0],
                &mut move_cancelled,
            );

            let raw_text = format!("soak chat {tick}");
            let mut message = mod_api::Text::literal(raw_text.clone());
            let mut replies = Vec::new();
            let mut chat_cancelled = false;
            mod_api::dispatch_server_chat(
                &mut host,
                mod_api::calls::ServerChatCall {
                    player_id: 501,
                    player: ada_uuid,
                    username: "Ada",
                    raw_text: raw_text.as_str(),
                    message: &mut message,
                    replies: &mut replies,
                    cancel: &mut chat_cancelled,
                },
            );

            let console_line = CONSOLE_COMMANDS[tick % CONSOLE_COMMANDS.len()];
            let _ = dispatch_through_bridge(&handle, &mut host, &console, console_line);
            let player_line = PLAYER_COMMANDS[tick % PLAYER_COMMANDS.len()];
            let _ = dispatch_through_bridge(&handle, &mut host, &player_actor, player_line);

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
            samples.push(started.elapsed().as_secs_f64() * 1000.0);
        }

        let mut sorted = samples;
        sorted.sort_by(|a, b| a.total_cmp(b));
        let p50 = percentile(&sorted, 50);
        let p95 = percentile(&sorted, 95);
        let p99 = percentile(&sorted, 99);
        let max = *sorted.last().expect("soak samples");
        assert!(
            sorted
                .iter()
                .all(|sample| sample.is_finite() && *sample >= 0.0)
        );
        assert!(
            p99 < 50.0,
            "43-plugin soak p99 must stay well under 50 ms/tick, got {p99:.4} ms"
        );
        assert!(max < 1_000.0, "unexpected tick stall: max={max:.4} ms");

        {
            let state = handle.state();
            for name in ALL_PLUGINS {
                assert_eq!(
                    state.plugins.state(name),
                    Some(&PluginState::Enabled),
                    "{name} stopped while enabled during soak"
                );
                let history = state.fault_governor().fault_history(name, 16);
                assert!(
                    !history.contains(&FaultKind::Panic),
                    "{name} recorded an isolated panic during soak: {history:?}"
                );
                assert_ne!(
                    state.fault_governor().plugin_health(name),
                    PluginHealth::Quarantined,
                    "{name} was quarantined during soak"
                );
            }
            assert_eq!(
                state.fault_governor().deferred_unload_count(),
                0,
                "soak scheduled deferred plugin unloads"
            );
            let coreprotect = state
                .services
                .get::<CoreProtectService>()
                .expect("coreprotect service still registered");
            coreprotect.flush().expect("flush coreprotect soak logs");
            assert_eq!(
                coreprotect.stats().dropped,
                0,
                "coreprotect dropped soak logs"
            );
        }
        assert_eq!(handle.reentrant_drops(), 0, "soak dropped hooks");

        if graceful_stop {
            mod_api::dispatch_server_stopping(&mut host, true);
            let state = handle.state();
            for name in ALL_PLUGINS {
                assert_eq!(
                    state.plugins.state(name),
                    Some(&PluginState::Disabled),
                    "{name} did not disable cleanly"
                );
            }
            assert_eq!(handle.reentrant_drops(), 0, "shutdown dropped hooks");
        } else {
            // `mod_api::testing::with_mods` leaks its Mods for the test process lifetime, so replace
            // the live bridge state to drop every plugin, task, service, and background worker
            // without running plugin disable hooks. This is the hard-crash boundary.
            let mut state = handle.state();
            *state = sunrise_sdk_bridge::BridgeState::default();
        }

        RuntimeReport {
            enabled,
            conflicts,
            command_count,
            ticks,
            p50_ms: p50,
            p95_ms: p95,
            p99_ms: p99,
            max_ms: max,
        }
    });
    drop(handle);
    report
}

#[test]
fn all_43_plugins_boot_soak_and_crash_restart_together() {
    let data_dir = TempDataDir::new("soak-43-plugins");
    seed_coreprotect(data_dir.path());

    let first = run_runtime(data_dir.path(), SOAK_TICKS, false);
    assert_eq!(
        first.enabled,
        ALL_PLUGINS.len(),
        "expected 43/43 plugins enabled on first boot"
    );
    println!(
        "SOAK43_BOOT enabled={}/{} commands={} conflicts={}",
        first.enabled,
        ALL_PLUGINS.len(),
        first.command_count,
        first.conflicts.len()
    );
    for conflict in &first.conflicts {
        println!(
            "SOAK43_CONFLICT command={} aliases={:?} message={}",
            conflict.command, conflict.aliases, conflict.message
        );
    }
    println!(
        "SOAK43_SOAK ticks={} p50_ms={:.4} p95_ms={:.4} p99_ms={:.4} max_ms={:.4} dropped=0 panics=0",
        first.ticks, first.p50_ms, first.p95_ms, first.p99_ms, first.max_ms
    );

    // Simulate a hard crash: the first runtime was dropped without server_stopping or plugin disable.
    let restart = run_runtime(data_dir.path(), RESTART_TICKS, true);
    assert_eq!(
        restart.enabled,
        ALL_PLUGINS.len(),
        "expected 43/43 plugins enabled after crash-restart"
    );
    assert_eq!(
        restart.command_count, first.command_count,
        "command registrations changed after restart"
    );
    assert_eq!(
        restart.conflicts, first.conflicts,
        "command conflicts changed after restart"
    );
    println!(
        "SOAK43_CRASH_RESTART enabled={}/{} ticks={} commands={} conflicts={} p50_ms={:.4} p95_ms={:.4} p99_ms={:.4} max_ms={:.4} dropped=0 panics=0",
        restart.enabled,
        ALL_PLUGINS.len(),
        restart.ticks,
        restart.command_count,
        restart.conflicts.len(),
        restart.p50_ms,
        restart.p95_ms,
        restart.p99_ms,
        restart.max_ms
    );
}
