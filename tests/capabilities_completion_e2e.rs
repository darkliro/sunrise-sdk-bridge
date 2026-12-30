use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use sunrise_plugin_sdk::advancement::{AdvancementHost, AdvancementOwner, AdvancementRequest};
use sunrise_plugin_sdk::chunk_world::{ChunkTicketOwner, ChunkWorldHost};
use sunrise_plugin_sdk::component::Component;
use sunrise_plugin_sdk::error::SdkResult;
use sunrise_plugin_sdk::hologram::{HologramHost, HologramOwner};
use sunrise_plugin_sdk::identity::{PlayerId, WorldId};
use sunrise_plugin_sdk::manager::{Plugin, PluginContext};
use sunrise_plugin_sdk::network::{NetworkHost, NetworkOwner};
use sunrise_plugin_sdk::pdc::NamespacedKey;
use sunrise_plugin_sdk::plugin::{ApiVersion, PluginMeta};
use sunrise_plugin_sdk::server::ServerContext;
use sunrise_plugin_sdk::spatial::Location;
use sunrise_plugin_sdk::world::WorldUuid;
use sunrise_sdk_bridge::capabilities::advancement::BridgeAdvancementHost;
use sunrise_sdk_bridge::capabilities::chunk_world::BridgeChunkWorldHost;
use sunrise_sdk_bridge::capabilities::hologram::BridgeHologramHost;
use sunrise_sdk_bridge::capabilities::network::BridgeNetworkHost;
use sunrise_sdk_bridge::{ActiveBridgeContext, BridgeMod};

#[path = "support/native_host.rs"]
mod native_host;

use native_host::NativeHost;

static NEXT_TEMP_DATA_DIR: AtomicU64 = AtomicU64::new(0);

struct TempDataDir {
    path: PathBuf,
}

impl TempDataDir {
    fn new(tag: &str) -> Self {
        let unique = NEXT_TEMP_DATA_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sunrise-sdk-bridge-caps-{tag}-{}-{unique}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp data dir");
        Self { path }
    }
}

impl Drop for TempDataDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[derive(Clone)]
struct OwnerTokens {
    hologram: HologramOwner,
    advancement: AdvancementOwner,
    network: NetworkOwner,
    chunk_ticket: ChunkTicketOwner,
}

struct TokenProbe {
    meta: PluginMeta,
    tokens: Arc<Mutex<Option<OwnerTokens>>>,
}

impl TokenProbe {
    fn new(tokens: Arc<Mutex<Option<OwnerTokens>>>) -> Self {
        Self {
            meta: PluginMeta::new("owner-probe", "0.1.0").with_api_version(ApiVersion::new(8, 0)),
            tokens,
        }
    }
}

impl Plugin for TokenProbe {
    fn meta(&self) -> &PluginMeta {
        &self.meta
    }

    fn on_enable(&mut self, ctx: &mut PluginContext<'_>) -> SdkResult<()> {
        let owners = OwnerTokens {
            hologram: ctx.hologram_owner(),
            advancement: ctx.advancement_owner(),
            network: ctx.network_owner(),
            chunk_ticket: ctx.chunk_ticket_owner(),
        };
        *self.tokens.lock().expect("token lock") = Some(owners);
        Ok(())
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

fn mint_owner_tokens(tag: &str) -> OwnerTokens {
    let data_dir = TempDataDir::new(tag);
    let bridge = BridgeMod::with_data_dir(&data_dir.path);
    let handle = bridge.clone();
    let tokens = Arc::new(Mutex::new(None));
    {
        let mut state = handle.state();
        state
            .plugins
            .register(Box::new(TokenProbe::new(Arc::clone(&tokens))))
            .expect("register token probe");
    }
    let lifecycle = host_lifecycle();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "sunrise-sdk-bridge",
        Box::new(bridge),
    )]
    .into();
    mod_api::testing::with_mods(mods, || {
        let mut host = NativeHost::new();
        mod_api::dispatch_server_tick(
            &mut host,
            &lifecycle,
            mod_api::ServerTickPhase::ServerTickEnd {
                world_running: true,
            },
        );
    });
    tokens
        .lock()
        .expect("token lock")
        .take()
        .expect("probe enabled and minted owner tokens")
}

#[test]
fn advancement_registers_custom_criteria_and_flushes_native_ops() {
    let owners = mint_owner_tokens("advancement");
    let owner = owners.advancement;
    let player = PlayerId::new(7);
    let key = NamespacedKey::minecraft("custom/bridge_probe").expect("valid advancement key");

    let mut host = BridgeAdvancementHost::new();
    host.register_advancement(&owner, key.clone(), &["first", "second"])
        .expect("register custom advancement");
    assert!(
        host.grant_criterion(&owner, player, &key, "first")
            .expect("grant")
    );
    assert!(
        !host
            .grant_criterion(&owner, player, &key, "first")
            .expect("duplicate grant")
    );
    let progress = host
        .advancement_progress(&owner, player, &key)
        .expect("progress after grant");
    assert!(progress.awarded_criteria().contains("first"));
    assert!(progress.remaining_criteria().contains("second"));

    let mut native = NativeHost::new();
    native.join_player(player.as_u128(), 11, "Alex", 0);
    assert_eq!(host.pending_count(), 1);
    assert_eq!(host.flush_to(&mut native), 1);
    assert_eq!(host.pending_count(), 0);

    assert!(
        host.revoke_criterion(&owner, player, &key, "first")
            .expect("revoke")
    );
    assert!(
        !host
            .revoke_criterion(&owner, player, &key, "first")
            .expect("duplicate revoke")
    );
    assert_eq!(host.flush_to(&mut native), 1);

    let handle = host
        .award_advancement(
            &owner,
            AdvancementRequest::new(player, key.clone()).with_criterion("second"),
        )
        .expect("award advancement");
    assert_eq!(host.flush_to(&mut native), 1);
    assert!(
        host.revoke_advancement(&owner, handle)
            .expect("revoke advancement")
    );
    assert_eq!(host.flush_to(&mut native), 1);
}

#[test]
fn hologram_tracks_and_flushes_per_player_visibility() {
    let owners = mint_owner_tokens("hologram");
    let owner = owners.hologram;
    let player = PlayerId::new(21);
    let world = WorldId::new("minecraft:overworld").expect("valid world id");
    let location = Location::new(world.clone(), 1.5, 64.0, 2.5, 0.0, 0.0);
    let lines = [Component::text("Bridge hologram")];

    let mut host = BridgeHologramHost::new();
    let handle = host
        .spawn_text_display(&owner, &world, &location, &lines)
        .expect("spawn hologram");
    let _ = host.take_packets();

    host.engine_mut()
        .update_player_visibility(&owner, handle, player, false)
        .expect("record engine visibility");
    let mut native = NativeHost::new();
    assert_eq!(host.flush_to(&mut native), 1);
    assert_eq!(host.player_visibility(handle, player), Some(false));
    assert_eq!(
        host.visibility_overrides().get(&(handle, player)).copied(),
        Some(false)
    );

    assert!(host.set_player_visibility(handle, player, true).is_ok());
    assert_eq!(host.player_visibility(handle, player), Some(true));
    assert!(host.set_player_visibility(handle, player, false).is_ok());
    assert_eq!(host.player_visibility(handle, player), Some(false));

    let unknown = sunrise_plugin_sdk::hologram::TextDisplayHandle(99_999);
    assert!(host.set_player_visibility(unknown, player, true).is_err());

    assert_eq!(host.cleanup_player(player), 1);
    assert_eq!(host.player_visibility(handle, player), None);
}

#[test]
fn chunk_world_syncs_native_level_world_uuids() {
    let world = WorldId::new("minecraft:overworld").expect("valid world id");
    let host = NativeHost::new();
    let mut chunk_host = BridgeChunkWorldHost::new();
    chunk_host.sync_native_worlds(&host);

    let uuid = WorldUuid::for_world_id(&world);
    assert!(chunk_host.is_world_loaded(&world));
    assert_eq!(chunk_host.world_uuid(&world), Some(uuid));
    assert_eq!(chunk_host.world_id_by_uuid(&uuid), Some(world.clone()));
    assert_eq!(chunk_host.native_world_uuids().get(&world), Some(&uuid));

    // The tick path also synchronizes native levels into an active bridge context.
    let owners = mint_owner_tokens("chunk-world");
    let data_dir = TempDataDir::new("chunk-world-tick");
    let bridge = BridgeMod::with_data_dir(&data_dir.path);
    let handle = bridge.clone();
    {
        let mut state = handle.state();
        state
            .plugins
            .register(Box::new(TokenProbe::new(Arc::new(Mutex::new(None)))))
            .expect("register probe");
    }
    let lifecycle = host_lifecycle();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "sunrise-sdk-bridge",
        Box::new(bridge),
    )]
    .into();
    mod_api::testing::with_mods(mods, || {
        let mut native = NativeHost::new();
        mod_api::dispatch_server_tick(
            &mut native,
            &lifecycle,
            mod_api::ServerTickPhase::ServerTickEnd {
                world_running: true,
            },
        );
        let mut state = handle.state();
        let mut ctx = ActiveBridgeContext::new(&mut native, &mut state);
        let chunk_host = ctx.chunk_world_host().expect("chunk world host");
        assert_eq!(chunk_host.world_uuid(&world), Some(uuid));
        assert_eq!(chunk_host.world_id_by_uuid(&uuid), Some(world.clone()));
    });

    // Creating and unloading a custom world keeps its UUID mapped while loaded.
    let mut chunk_host = BridgeChunkWorldHost::new();
    let owner = owners.chunk_ticket;
    let custom = WorldId::new("bridge:probe").expect("valid custom world id");
    let created = chunk_host
        .create_world(&owner, &custom, Default::default())
        .expect("create custom world");
    assert_eq!(chunk_host.world_uuid(&custom), Some(created));
    assert!(
        chunk_host
            .unload_world(&owner, &custom)
            .expect("unload world")
    );
}

#[test]
fn network_queues_and_flushes_player_transfer_through_native_command() {
    let owners = mint_owner_tokens("network");
    let owner = owners.network;
    let player = PlayerId::new(42);
    let mut host = BridgeNetworkHost::new();
    host.register_channel(&owner, "probe:main")
        .expect("register channel");
    host.transfer_player(&owner, player, "lobby.example:25566")
        .expect("queue transfer");
    host.transfer_player(&owner, player, "lobby.example")
        .expect("queue default-port transfer");
    assert_eq!(host.transfers().len(), 2);
    assert!(host.transfer_player(&owner, player, "   ").is_err());

    let mut native = NativeHost::new();
    native.join_player(player.as_u128(), 7, "Alex", 0);
    assert_eq!(host.flush_to(&mut native), 2);
    assert!(host.transfers().is_empty());
    assert_eq!(
        native.executed_commands(),
        &[
            "transfer lobby.example 25566 Alex".to_owned(),
            "transfer lobby.example 25565 Alex".to_owned(),
        ]
    );

    host.cleanup_plugin(owner.plugin_name());
    assert!(
        host.transfer_player(&owner, player, "lobby.example")
            .is_err()
    );
}
