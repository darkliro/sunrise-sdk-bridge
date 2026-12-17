//! Accurate SDK 8.1.2 metadata for the eleven owner-bound host capabilities and seven production recipes.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Capability {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub api_stability: &'static str,
    pub host_trait: &'static str,
    pub trait_path: &'static str,
    pub server_accessor: &'static str,
    pub owner_type: &'static str,
    pub owner_path: &'static str,
    pub owner_method: &'static str,
    pub cleanup_on_disable: &'static str,
    pub snippet: &'static str,
    pub bridge_status: &'static str,
}

pub const CAPABILITIES: [Capability; 18] = [
    Capability {
        id: "batch",
        bridge_status: "supported",
        title: "Atomic block batches",
        description: "Stage block writes over one inclusive world region and flush them atomically through a panic-safe, vetoable batch event.",
        api_stability: "8.0 core",
        host_trait: "BatchHost",
        trait_path: "sunrise_plugin_sdk::capabilities::BatchHost",
        server_accessor: "batch_host()",
        owner_type: "BatchOwner",
        owner_path: "sunrise_plugin_sdk::capabilities::BatchOwner",
        owner_method: "batch_owner()",
        cleanup_on_disable: "Call BatchHost::revoke_batches(&owner) for any open batches in on_disable; PluginManager also runs revoke_plugin_batches during host teardown after on_disable. Flush or drop handles explicitly and never rely on a revoked handle.",
        snippet: r#"use sunrise_plugin_sdk::capabilities::{BatchHost, BatchOwner};
use sunrise_plugin_sdk::prelude::*;

fn fill_region(server: &mut dyn ServerContext, owner: &BatchOwner, world: &WorldId) -> SdkResult<()> {
    let Some(host) = server.batch_host() else { return Ok(()) };
    let region = BatchRegion::new(
        world.clone(),
        BlockPos::new(0, 64, 0),
        BlockPos::new(1, 64, 0),
    )?;
    let mut batch = host.open_batch(owner, region, BatchOptions::default())?;
    batch.set_block(BlockPos::new(0, 64, 0), BlockState::new(MaterialId::STONE))?;
    let _ = host.flush_batch(owner, batch)?.applied;
    Ok(())
}"#,
    },
    Capability {
        id: "chunk_world",
        bridge_status: "partial",
        title: "Chunk tickets and world lifecycle",
        description: "Create, load, unload, and delete worlds; hold owner-bound chunk tickets; and run bounded pre-generation jobs.",
        api_stability: "8.0 core",
        host_trait: "ChunkWorldHost",
        trait_path: "sunrise_plugin_sdk::chunk_world::ChunkWorldHost",
        server_accessor: "chunk_world_host()",
        owner_type: "ChunkTicketOwner",
        owner_path: "sunrise_plugin_sdk::chunk_world::ChunkTicketOwner",
        owner_method: "chunk_ticket_owner()",
        cleanup_on_disable: "Release stored tickets with ChunkWorldHost::remove_chunk_ticket and cancel pre-generation with cancel_pregen in on_disable; host teardown also calls cleanup_plugin to revoke every ticket and job held by the plugin generation.",
        snippet: r#"use sunrise_plugin_sdk::chunk_world::{ChunkTicketOwner, ChunkWorldHost};
use sunrise_plugin_sdk::prelude::*;

fn keep_chunk_loaded(
    server: &mut dyn ServerContext,
    owner: &ChunkTicketOwner,
    world: &WorldId,
) -> SdkResult<()> {
    let Some(host) = server.chunk_world_host() else { return Ok(()) };
    let ticket = host.add_chunk_ticket(owner, world, ChunkPos::new(0, 0))?;
    let _ = host.ticket_count(owner);
    let _ = host.is_chunk_generated(world, ChunkPos::new(0, 0));
    host.remove_chunk_ticket(owner, ticket)?;
    Ok(())
}"#,
    },
    Capability {
        id: "display",
        bridge_status: "supported",
        title: "Sidebars, teams, and boss bars",
        description: "Drive per-player sidebars, teams, and boss bars through the host-rendered display surface with per-plugin packet budgets.",
        api_stability: "8.0 core",
        host_trait: "DisplayHost",
        trait_path: "sunrise_plugin_sdk::display::DisplayHost",
        server_accessor: "display_host()",
        owner_type: "DisplayOwner",
        owner_path: "sunrise_plugin_sdk::display::DisplayOwner",
        owner_method: "display_owner()",
        cleanup_on_disable: "Remove owned sidebars, teams, and boss bars with remove_sidebar, remove_team, and remove_boss_bar in on_disable, or drop the handles and let host teardown call cleanup_plugin, which removes every object owned by the plugin and resets affected players.",
        snippet: r#"use sunrise_plugin_sdk::display::{DisplayHost, DisplayOwner};
use sunrise_plugin_sdk::prelude::*;

fn show_sidebar(
    server: &mut dyn ServerContext,
    owner: &DisplayOwner,
    player: PlayerId,
) -> SdkResult<SidebarHandle> {
    let Some(host) = server.display_host() else { return Err(SdkError::Unsupported("display".to_owned())); };
    let title = Component::text("Sunrise");
    let lines = [Component::text("line 1"), Component::text("line 2")];
    let handle = host.set_sidebar(owner, player, &title, &lines)?;
    host.update_sidebar(owner, handle, &title, &lines)?;
    Ok(handle)
}"#,
    },
    Capability {
        id: "inventory_tx",
        bridge_status: "supported",
        title: "Atomic inventory transactions",
        description: "Lock inventories in total order, validate availability, stage item transfers, and commit atomically with stale-inventory detection.",
        api_stability: "8.0 core",
        host_trait: "InventoryTxHost",
        trait_path: "sunrise_plugin_sdk::inventory_tx::InventoryTxHost",
        server_accessor: "inventory_tx_host()",
        owner_type: "InventoryTxOwner",
        owner_path: "sunrise_plugin_sdk::inventory_tx::InventoryTxOwner",
        owner_method: "inventory_tx_owner()",
        cleanup_on_disable: "Call InventoryTx::abort on any transaction still open in on_disable and release stored locks; host teardown calls abort_plugin_transactions to revoke the generation and abort all open transactions, and on_player_disconnect invalidates player inventories.",
        snippet: r#"use sunrise_plugin_sdk::inventory_tx::{InventorySlot, InventoryTxHost, InventoryTxOwner, TxError};
use sunrise_plugin_sdk::prelude::*;

fn move_item(
    server: &mut dyn ServerContext,
    owner: &InventoryTxOwner,
    from: InventorySlot,
    to: InventorySlot,
) -> Result<(), TxError> {
    let Some(host) = server.inventory_tx_host() else { return Ok(()) };
    let mut tx = host.begin_transaction(owner)?;
    tx.reserve(&[from, to])?;
    tx.transfer(from, to, 1)?;
    tx.commit()
}"#,
    },
    Capability {
        id: "network",
        bridge_status: "partial",
        title: "Plugin channels and player transfer",
        description: "Register owner-bound plugin messaging channels, send plugin messages to players, and request cross-server player transfers.",
        api_stability: "8.0 core",
        host_trait: "NetworkHost",
        trait_path: "sunrise_plugin_sdk::network::NetworkHost",
        server_accessor: "network_host()",
        owner_type: "NetworkOwner",
        owner_path: "sunrise_plugin_sdk::network::NetworkOwner",
        owner_method: "network_owner()",
        cleanup_on_disable: "Call NetworkHost::unregister_channel for every channel registered by the plugin in on_disable; host teardown also calls unregister_plugin_channels to remove all channels owned by the plugin.",
        snippet: r#"use sunrise_plugin_sdk::network::{NetworkHost, NetworkOwner};
use sunrise_plugin_sdk::prelude::*;

fn notify(
    server: &mut dyn ServerContext,
    owner: &NetworkOwner,
    player: PlayerId,
) -> SdkResult<()> {
    let Some(host) = server.network_host() else { return Ok(()) };
    let channel = "myplugin:main";
    host.register_channel(owner, channel)?;
    host.send_plugin_message(owner, player, channel, b"ping")?;
    host.unregister_channel(owner, channel)?;
    Ok(())
}"#,
    },
    Capability {
        id: "hologram",
        bridge_status: "partial",
        title: "TextDisplay holograms",
        description: "Spawn, update, and remove owner-bound holograms rendered through the host's packet budget.",
        api_stability: "8.0 core",
        host_trait: "HologramHost",
        trait_path: "sunrise_plugin_sdk::hologram::HologramHost",
        server_accessor: "hologram_host()",
        owner_type: "HologramOwner",
        owner_path: "sunrise_plugin_sdk::hologram::HologramOwner",
        owner_method: "hologram_owner()",
        cleanup_on_disable: "Remove owned TextDisplay handles with HologramHost::remove_text_display in on_disable; host teardown calls cleanup_plugin (and may call cleanup_player or cleanup_chunk) to remove every hologram owned by the plugin.",
        snippet: r#"use sunrise_plugin_sdk::hologram::{HologramHost, HologramOwner};
use sunrise_plugin_sdk::prelude::*;

fn spawn_label(
    server: &mut dyn ServerContext,
    owner: &HologramOwner,
    world: &WorldId,
) -> SdkResult<Option<TextDisplayHandle>> {
    let Some(host) = server.hologram_host() else { return Ok(None) };
    let location = Location::at(world.clone(), 0.5, 64.0, 0.5);
    let lines = [Component::text("Hello, Sunrise")];
    let handle = host.spawn_text_display(owner, world, &location, &lines)?;
    host.update_text_display(owner, handle, &[Component::text("Updated")])?;
    Ok(Some(handle))
}"#,
    },
    Capability {
        id: "effect",
        bridge_status: "supported",
        title: "Typed particles and sounds",
        description: "Emit typed particles at locations and play typed sounds to players, routed through the owning plugin's packet budget.",
        api_stability: "8.0 core",
        host_trait: "EffectHost",
        trait_path: "sunrise_plugin_sdk::effect::EffectHost",
        server_accessor: "effect_host()",
        owner_type: "EffectOwner",
        owner_path: "sunrise_plugin_sdk::effect::EffectOwner",
        owner_method: "effect_owner()",
        cleanup_on_disable: "Effects are one-shot packets, so on_disable only drops the owner token and stops future sends; host teardown calls EffectHost::cleanup_plugin to clear pending effect packets and revoke the plugin generation.",
        snippet: r#"use sunrise_plugin_sdk::effect::{EffectHost, EffectOwner};
use sunrise_plugin_sdk::prelude::*;

fn play_effect(
    server: &mut dyn ServerContext,
    owner: &EffectOwner,
    location: &Location,
) -> SdkResult<()> {
    let Some(host) = server.effect_host() else { return Ok(()) };
    let particle = Particle::new(NamespacedKey::minecraft_static("flame"), 4, 0.1, 0.2, 0.3, 0.05);
    host.spawn_particle(owner, location, &particle)?;
    let sound = Sound::new(NamespacedKey::minecraft_static("entity.experience_orb.pickup"), SoundCategory::Master, 1.0, 1.0)?;
    host.play_sound(owner, PlayerId::new(1), &sound)?;
    Ok(())
}"#,
    },
    Capability {
        id: "custom_entity",
        bridge_status: "supported",
        title: "Bounded NBT custom entities",
        description: "Spawn and remove bounded NBT custom entities bound to the owning plugin's identity and quota.",
        api_stability: "8.0 core",
        host_trait: "CustomEntityHost",
        trait_path: "sunrise_plugin_sdk::custom_entity::CustomEntityHost",
        server_accessor: "custom_entity_host()",
        owner_type: "CustomEntityOwner",
        owner_path: "sunrise_plugin_sdk::custom_entity::CustomEntityOwner",
        owner_method: "custom_entity_owner()",
        cleanup_on_disable: "Remove owned entity handles with CustomEntityHost::remove_nbt_entity in on_disable; host teardown calls cleanup_plugin to remove every custom entity owned by the plugin generation.",
        snippet: r#"use sunrise_plugin_sdk::custom_entity::{CustomEntityHost, CustomEntityOwner};
use sunrise_plugin_sdk::prelude::*;

fn spawn_marker(
    server: &mut dyn ServerContext,
    owner: &CustomEntityOwner,
    world: &WorldId,
) -> SdkResult<()> {
    let Some(host) = server.custom_entity_host() else { return Ok(()) };
    let location = Location::at(world.clone(), 0.0, 64.0, 0.0);
    let nbt = NbtCompound::new();
    let handle = host.spawn_nbt_entity(owner, world, &location, &nbt)?;
    host.remove_nbt_entity(owner, handle)?;
    Ok(())
}"#,
    },
    Capability {
        id: "advancement",
        bridge_status: "partial",
        title: "Advancements and criteria",
        description: "Award and revoke advancements, track player progress, and optionally register custom advancements and criteria on the 8.1 additive host seam.",
        api_stability: "8.1 additive",
        host_trait: "AdvancementHost",
        trait_path: "sunrise_plugin_sdk::advancement::AdvancementHost",
        server_accessor: "advancement_host()",
        owner_type: "AdvancementOwner",
        owner_path: "sunrise_plugin_sdk::advancement::AdvancementOwner",
        owner_method: "advancement_owner()",
        cleanup_on_disable: "Revoke owned handles with AdvancementHost::revoke_advancement in on_disable; host teardown calls cleanup_plugin to clear plugin-owned awards, custom advancements, and progress records. The accessor defaults to None on 8.0 hosts.",
        snippet: r#"use sunrise_plugin_sdk::advancement::{AdvancementHost, AdvancementOwner, AdvancementRequest};
use sunrise_plugin_sdk::prelude::*;

fn award(
    server: &mut dyn ServerContext,
    owner: &AdvancementOwner,
    player: PlayerId,
) -> SdkResult<()> {
    let Some(host) = server.advancement_host() else { return Ok(()) };
    let key = NamespacedKey::minecraft("story/root")?;
    let request = AdvancementRequest::new(player, key).with_criterion("crafted");
    let handle = host.award_advancement(owner, request)?;
    host.revoke_advancement(owner, handle)?;
    Ok(())
}"#,
    },
    Capability {
        id: "loot",
        bridge_status: "supported",
        title: "Loot table generation",
        description: "Generate owner-bound loot handles from requests and optionally register custom weighted loot tables on the 8.1 additive host seam.",
        api_stability: "8.1 additive",
        host_trait: "LootHost",
        trait_path: "sunrise_plugin_sdk::loot::LootHost",
        server_accessor: "loot_host()",
        owner_type: "LootOwner",
        owner_path: "sunrise_plugin_sdk::loot::LootOwner",
        owner_method: "loot_owner()",
        cleanup_on_disable: "Consume pending handles with LootHost::take_loot and unregister custom tables with unregister_table in on_disable; host teardown calls cleanup_plugin to clear generated loot, pending handles, and custom tables. The accessor defaults to None on 8.0 hosts.",
        snippet: r#"use sunrise_plugin_sdk::loot::{LootHost, LootOwner};
use sunrise_plugin_sdk::loot::LootRequest;
use sunrise_plugin_sdk::prelude::*;

fn roll_loot(server: &mut dyn ServerContext, owner: &LootOwner, world: &WorldId) -> SdkResult<()> {
    let Some(host) = server.loot_host() else { return Ok(()) };
    let key = NamespacedKey::minecraft("chests/simple_dungeon")?;
    let location = Location::at(world.clone(), 0.0, 64.0, 0.0);
    let request = LootRequest::new(key, world.clone(), location);
    let handle = host.generate_loot(owner, request)?;
    let drops = host.take_loot(owner, handle)?;
    let _ = drops.len();
    let _ = host.pending_loot_count(owner);
    Ok(())
}"#,
    },
    Capability {
        id: "enchantment",
        bridge_status: "supported",
        title: "Enchantment application",
        description: "Apply and remove owner-bound enchantments, read enchanted items, and optionally register custom enchantments on the 8.1 additive host seam.",
        api_stability: "8.1 additive",
        host_trait: "EnchantmentHost",
        trait_path: "sunrise_plugin_sdk::enchantment::EnchantmentHost",
        server_accessor: "enchantment_host()",
        owner_type: "EnchantmentOwner",
        owner_path: "sunrise_plugin_sdk::enchantment::EnchantmentOwner",
        owner_method: "enchantment_owner()",
        cleanup_on_disable: "Remove owned enchantment handles with EnchantmentHost::remove_enchantment and unregister custom enchantments in on_disable; host teardown calls cleanup_plugin to clear plugin-owned enchantments and custom registrations. The accessor defaults to None on 8.0 hosts.",
        snippet: r#"use sunrise_plugin_sdk::enchantment::{EnchantmentHost, EnchantmentOwner, EnchantmentRequest};
use sunrise_plugin_sdk::prelude::*;

fn enchant(
    server: &mut dyn ServerContext,
    owner: &EnchantmentOwner,
    player: PlayerId,
) -> SdkResult<()> {
    let Some(host) = server.enchantment_host() else { return Ok(()) };
    let key = NamespacedKey::minecraft_static("sharpness");
    let request = EnchantmentRequest::new(player, ItemStack::new(MaterialId::DIAMOND_SWORD, 1)?, key, 5);
    let handle = host.apply_enchantment(owner, request)?;
    host.remove_enchantment(owner, handle)?;
    Ok(())
}"#,
    },
    Capability {
        id: "multitick_scheduler",
        bridge_status: "supported",
        title: "Multitick repeating scheduler",
        description: "Store an owner-bound FoliaOwner and FoliaTaskId from GlobalRegionScheduler::run_at_fixed_rate and cancel the repeating task explicitly in on_disable.",
        api_stability: "recipe",
        host_trait: "GlobalRegionScheduler",
        trait_path: "sunrise_plugin_sdk::folia::GlobalRegionScheduler",
        server_accessor: "global_scheduler_mut()",
        owner_type: "FoliaOwner",
        owner_path: "sunrise_plugin_sdk::folia::FoliaOwner",
        owner_method: "folia_owner()",
        cleanup_on_disable: "Take the stored FoliaOwner and FoliaTaskId in on_disable and call ServerContext::global_scheduler_mut().cancel(&owner, task); host teardown also revokes tasks owned by the plugin generation.",
        snippet: r#"use sunrise_plugin_sdk::folia::{FoliaOwner, FoliaTaskId, GlobalRegionScheduler};
use sunrise_plugin_sdk::prelude::*;

struct Scheduler { owner: Option<FoliaOwner>, task: Option<FoliaTaskId> }
fn on_enable(state: &mut Scheduler, ctx: &mut PluginContext<'_>) -> SdkResult<()> {
    let owner = ctx.folia_owner();
    state.task = Some(ctx.server().global_scheduler_mut().run_at_fixed_rate(&owner, 20, 20, Box::new(|_, _| {}))?);
    state.owner = Some(owner);
    Ok(())
}

fn on_disable(state: &mut Scheduler, ctx: &mut PluginContext<'_>) -> SdkResult<()> {
    let (Some(owner), Some(task)) = (state.owner.take(), state.task.take()) else { return Ok(()) };
    ctx.server().global_scheduler_mut().cancel(&owner, task)
}"#,
    },
    Capability {
        id: "crash_safe_persistence",
        bridge_status: "supported",
        title: "Crash-safe atomic persistence",
        description: "Load and save dirty-tracked plugin state through ConfigStore::load_raw/save_raw (FileConfigStore writes atomically via a temporary file and rename, without sync_all or directory fsync), flushing on PlayerQuitEvent and in on_disable.",
        api_stability: "recipe",
        host_trait: "PluginContext",
        trait_path: "sunrise_plugin_sdk::manager::PluginContext",
        server_accessor: "config()",
        owner_type: "EventOwner",
        owner_path: "sunrise_plugin_sdk::event::EventOwner",
        owner_method: "event_owner()",
        cleanup_on_disable: "Flush the dirty store in on_disable with ConfigStore::save_raw so pending changes are atomically written, and flush again from the PlayerQuitEvent subscription; sunrise-sdk-bridge uses FileConfigStore rooted at the plugin data dir (atomic temp-file + rename writes, without sync_all or directory fsync).",
        snippet: r#"use sunrise_plugin_sdk::config::{ConfigStore, ScopedConfigStore};
use sunrise_plugin_sdk::prelude::*;

struct Store { path: String, dirty: bool, error: Option<SdkError> }
fn flush(config: &dyn ConfigStore, store: &mut Store) -> SdkResult<()> {
    if !store.dirty { return Ok(()); }
    config.save_raw(&store.path, "state").map_err(|err| SdkError::PluginError(err.to_string()))?;
    store.dirty = false;
    Ok(())
}
fn on_enable(ctx: &mut PluginContext<'_>, store: std::sync::Arc<std::sync::Mutex<Store>>) -> SdkResult<()> {
    let plugin = ctx.plugin_name().to_owned(); let _ = ctx.config().load_raw("state.json")?; if let Ok(mut store) = store.lock() { store.path = "state.json".to_owned(); }
    ctx.subscribe::<PlayerQuitEvent>(EventPriority::Normal, move |_, server| { let config = ScopedConfigStore::new(server.config(), &plugin); if let Ok(mut store) = store.lock() { store.dirty = true; if let Err(err) = flush(&config, &mut store) { store.error = Some(err); } } }); Ok(())
}
fn on_disable(ctx: &mut PluginContext<'_>, store: &mut Store) -> SdkResult<()> { flush(&ctx.config(), store)?; match store.error.take() { Some(err) => Err(err), None => Ok(()) } }"#,
    },
    Capability {
        id: "world_uuid_guard",
        bridge_status: "partial",
        title: "WorldUuid write guard",
        description: "Resolve a WorldUuid from ChunkWorldHost::world_uuid with a WorldUuid::for_world_id fallback, pre-validate it before world writes, and clear the guard in on_disable.",
        api_stability: "recipe",
        host_trait: "ChunkWorldHost",
        trait_path: "sunrise_plugin_sdk::chunk_world::ChunkWorldHost",
        server_accessor: "chunk_world_host()",
        owner_type: "ChunkTicketOwner",
        owner_path: "sunrise_plugin_sdk::chunk_world::ChunkTicketOwner",
        owner_method: "chunk_ticket_owner()",
        cleanup_on_disable: "Clear the cached WorldUuid in on_disable so stale world identity cannot be reused after reload, and release any ChunkTicketOwner state; host teardown revokes tickets owned by the plugin generation.",
        snippet: r#"use sunrise_plugin_sdk::chunk_world::ChunkWorldHost;
use sunrise_plugin_sdk::prelude::*;
struct Guard { world: WorldId, uuid: Option<WorldUuid> }
impl Guard {
    fn resolve(&mut self, server: &mut dyn ServerContext) -> WorldUuid {
        let uuid = server.chunk_world_host().and_then(|host| host.world_uuid(&self.world)).unwrap_or_else(|| WorldUuid::for_world_id(&self.world)); self.uuid = Some(uuid); uuid
    }
    fn write(&mut self, server: &mut dyn ServerContext, pos: BlockPos, state: BlockState) -> SdkResult<()> {
        let current = server.chunk_world_host().and_then(|host| host.world_uuid(&self.world)).unwrap_or_else(|| WorldUuid::for_world_id(&self.world));
        if self.uuid != Some(current) { return Err(SdkError::PluginError("stale world uuid".to_owned())); }
        let mut result = Ok(());
        if !server.chunk_world_host().is_some_and(|host| host.with_world_by_uuid(&current, &mut |world| { result = world.set_block(pos, state.clone()); })) { return Err(SdkError::PluginError("world unavailable".to_owned())); }
        result?; Ok(())
    }
    fn on_disable(&mut self) { self.uuid = None; } }"#,
    },
    Capability {
        id: "async_off_tick_planning",
        bridge_status: "supported",
        title: "Async off-tick planning",
        description: "Plan expensive work on a dedicated std::thread::spawn worker fed by an mpsc::channel, drain finished plans with Receiver::try_recv on the tick, and never block the tick.",
        api_stability: "recipe",
        host_trait: "PluginContext",
        trait_path: "sunrise_plugin_sdk::manager::PluginContext",
        server_accessor: "server()",
        owner_type: "EventOwner",
        owner_path: "sunrise_plugin_sdk::event::EventOwner",
        owner_method: "event_owner()",
        cleanup_on_disable: "In on_disable drop the Sender and join the worker JoinHandle so the std::thread::spawn worker exits; proven on sunrise-coreprotect for off-tick planning.",
        snippet: r#"use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use sunrise_plugin_sdk::prelude::*;

struct Planner { tx: Option<Sender<Plan>>, rx: Receiver<Plan>, worker: Option<JoinHandle<()>> }
fn on_enable(ctx: &mut PluginContext<'_>, items: Vec<Plan>) -> SdkResult<Planner> {
    let (tx, rx) = mpsc::channel();
    let worker = std::thread::spawn(move || { for item in items { let _ = item; } });
    let _ = ctx.server();
    Ok(Planner { tx: Some(tx), rx, worker: Some(worker) })
}
fn drain_tick(rx: &Receiver<Plan>) -> Vec<Plan> { let mut ready = Vec::new(); while let Ok(plan) = rx.try_recv() { ready.push(plan); } ready }
fn on_disable(mut planner: Planner) -> SdkResult<()> {
    planner.tx.take(); if let Some(worker) = planner.worker.take() { let _ = worker.join(); } Ok(())
}"#,
    },
    Capability {
        id: "tick_budget_slicing",
        bridge_status: "supported",
        title: "Tick budget slicing",
        description: "Bound each tick's apply work to MAX_TICK_BUDGET with Instant::now and resume the chunked apply loop on the next tick instead of stalling the server.",
        api_stability: "recipe",
        host_trait: "GlobalRegionScheduler",
        trait_path: "sunrise_plugin_sdk::folia::GlobalRegionScheduler",
        server_accessor: "global_scheduler_mut()",
        owner_type: "FoliaOwner",
        owner_path: "sunrise_plugin_sdk::folia::FoliaOwner",
        owner_method: "folia_owner()",
        cleanup_on_disable: "Clear pending work in on_disable so a cancelled apply loop cannot resume after reload; host teardown also revokes tasks owned by the plugin generation.",
        snippet: r#"use std::time::{Duration, Instant};
use sunrise_plugin_sdk::folia::GlobalRegionScheduler;
use sunrise_plugin_sdk::prelude::*;

const MAX_TICK_BUDGET: Duration = Duration::from_millis(8);
struct Budget { pending: Vec<BlockPos> }
fn apply_chunk(budget: &mut Budget, ctx: &mut PluginContext<'_>, world: &mut dyn WorldAccess) {
    let started = Instant::now();
    let _ = ctx.server().global_scheduler_mut();
    while started.elapsed() < MAX_TICK_BUDGET {
        let Some(pos) = budget.pending.pop() else { break; };
        let _ = world.set_block(pos, BlockState::new(MaterialId::STONE));
    }
}
fn on_disable(budget: &mut Budget) { budget.pending.clear(); }"#,
    },
    Capability {
        id: "dedicated_sqlite_wal_conn",
        bridge_status: "supported",
        title: "Dedicated SQLite WAL connections",
        description: "Open separate writer and reader rusqlite::Connection handles in on_enable with WAL journal mode and NORMAL synchronous, keeping database opens off the tick path.",
        api_stability: "recipe",
        host_trait: "PluginContext",
        trait_path: "sunrise_plugin_sdk::manager::PluginContext",
        server_accessor: "config()",
        owner_type: "EventOwner",
        owner_path: "sunrise_plugin_sdk::event::EventOwner",
        owner_method: "event_owner()",
        cleanup_on_disable: "Checkpoint and close both dedicated connections in on_disable so WAL state is flushed before shutdown; proven on sunrise-coreprotect.",
        snippet: r#"use rusqlite::Connection;
use sunrise_plugin_sdk::prelude::*;

struct Db { writer: Connection, reader: Connection }
fn on_enable(ctx: &mut PluginContext<'_>, path: &str) -> SdkResult<Db> {
    let _ = ctx.config();
    let writer = Connection::open(path).map_err(|e| SdkError::PluginError(e.to_string()))?;
    writer.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;").map_err(|e| SdkError::PluginError(e.to_string()))?;
    let reader = Connection::open(path).map_err(|e| SdkError::PluginError(e.to_string()))?;
    Ok(Db { writer, reader })
}
fn on_disable(db: Db) -> SdkResult<()> {
    db.writer.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").map_err(|e| SdkError::PluginError(e.to_string()))?;
    drop(db.reader); drop(db.writer); Ok(())
}"#,
    },
    Capability {
        id: "chunked_purge",
        bridge_status: "supported",
        title: "Chunked WAL purge",
        description: "Purge old rows in bounded 5_000-row DELETE FROM batches, checkpoint passively, and cap the WAL with PRAGMA journal_size_limit = 67108864 so disk usage stays flat.",
        api_stability: "recipe",
        host_trait: "PluginContext",
        trait_path: "sunrise_plugin_sdk::manager::PluginContext",
        server_accessor: "config()",
        owner_type: "EventOwner",
        owner_path: "sunrise_plugin_sdk::event::EventOwner",
        owner_method: "event_owner()",
        cleanup_on_disable: "Checkpoint and apply the journal size pragma in on_disable so a cancelled purge leaves bounded WAL files; proven on sunrise-coreprotect.",
        snippet: r#"use rusqlite::Connection;
use sunrise_plugin_sdk::prelude::*;

const PURGE_BATCH: usize = 5_000;
fn purge_batch(conn: &Connection) -> SdkResult<usize> {
    let deleted = conn.execute("DELETE FROM events WHERE id IN (SELECT id FROM events ORDER BY id LIMIT ?1)", [PURGE_BATCH as i64]).map_err(|e| SdkError::PluginError(e.to_string()))?;
    conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);").map_err(|e| SdkError::PluginError(e.to_string()))?;
    Ok(deleted)
}

fn on_disable(ctx: &mut PluginContext<'_>, conn: &Connection) -> SdkResult<()> {
    let _ = ctx.config();
    conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE); PRAGMA journal_size_limit = 67108864;").map_err(|e| SdkError::PluginError(e.to_string()))?;
    Ok(())
}"#,
    },
];

pub fn all() -> &'static [Capability] {
    &CAPABILITIES
}

pub fn find(id: &str) -> Option<&'static Capability> {
    CAPABILITIES.iter().find(|capability| capability.id == id)
}

pub fn search_capabilities(query: &str) -> Vec<&'static Capability> {
    let needle = query.trim().to_lowercase();
    CAPABILITIES
        .iter()
        .filter(|capability| {
            [
                capability.id,
                capability.host_trait,
                capability.description,
                capability.server_accessor,
            ]
            .iter()
            .any(|field| field.to_lowercase().contains(&needle))
        })
        .collect()
}

pub fn compat_matrix() -> serde_json::Value {
    serde_json::Value::Array(
        CAPABILITIES
            .iter()
            .map(|capability| {
                serde_json::json!({
                    "id": capability.id,
                    "trait_name": capability.host_trait,
                    "live_server_host": "supported",
                    "sunrise_sdk_bridge": capability.bridge_status,
                    "owner_method": capability.owner_method
                })
            })
            .collect(),
    )
}

pub fn ids() -> Vec<&'static str> {
    CAPABILITIES
        .iter()
        .map(|capability| capability.id)
        .collect()
}

pub fn host_ids() -> Vec<&'static str> {
    CAPABILITIES
        .iter()
        .filter(|capability| capability.api_stability != "recipe")
        .map(|capability| capability.id)
        .collect()
}

pub fn parse_csv(raw: &str) -> Result<Vec<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut selected: Vec<String> = Vec::new();
    for part in trimmed.split(',') {
        let id = part.trim();
        if id.is_empty() {
            return Err("empty capability id in capability list".to_owned());
        }
        match find(id) {
            None => {
                return Err(format!(
                    "unknown capability '{id}'; valid capabilities: {}",
                    ids().join(", ")
                ));
            }
            Some(capability) if capability.api_stability == "recipe" => {
                return Err(format!(
                    "recipe '{id}' is lookup-only and cannot be scaffolded; valid capabilities: {}",
                    host_ids().join(", ")
                ));
            }
            Some(_) => {}
        }
        if !selected.iter().any(|existing| existing == id) {
            selected.push(id.to_owned());
        }
    }
    Ok(selected)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXPECTED: [(&str, &str, &str, &str, &str, &str); 18] = [
        (
            "batch",
            "BatchHost",
            "batch_host()",
            "BatchOwner",
            "batch_owner()",
            "8.0 core",
        ),
        (
            "chunk_world",
            "ChunkWorldHost",
            "chunk_world_host()",
            "ChunkTicketOwner",
            "chunk_ticket_owner()",
            "8.0 core",
        ),
        (
            "display",
            "DisplayHost",
            "display_host()",
            "DisplayOwner",
            "display_owner()",
            "8.0 core",
        ),
        (
            "inventory_tx",
            "InventoryTxHost",
            "inventory_tx_host()",
            "InventoryTxOwner",
            "inventory_tx_owner()",
            "8.0 core",
        ),
        (
            "network",
            "NetworkHost",
            "network_host()",
            "NetworkOwner",
            "network_owner()",
            "8.0 core",
        ),
        (
            "hologram",
            "HologramHost",
            "hologram_host()",
            "HologramOwner",
            "hologram_owner()",
            "8.0 core",
        ),
        (
            "effect",
            "EffectHost",
            "effect_host()",
            "EffectOwner",
            "effect_owner()",
            "8.0 core",
        ),
        (
            "custom_entity",
            "CustomEntityHost",
            "custom_entity_host()",
            "CustomEntityOwner",
            "custom_entity_owner()",
            "8.0 core",
        ),
        (
            "advancement",
            "AdvancementHost",
            "advancement_host()",
            "AdvancementOwner",
            "advancement_owner()",
            "8.1 additive",
        ),
        (
            "loot",
            "LootHost",
            "loot_host()",
            "LootOwner",
            "loot_owner()",
            "8.1 additive",
        ),
        (
            "enchantment",
            "EnchantmentHost",
            "enchantment_host()",
            "EnchantmentOwner",
            "enchantment_owner()",
            "8.1 additive",
        ),
        (
            "multitick_scheduler",
            "GlobalRegionScheduler",
            "global_scheduler_mut()",
            "FoliaOwner",
            "folia_owner()",
            "recipe",
        ),
        (
            "crash_safe_persistence",
            "PluginContext",
            "config()",
            "EventOwner",
            "event_owner()",
            "recipe",
        ),
        (
            "world_uuid_guard",
            "ChunkWorldHost",
            "chunk_world_host()",
            "ChunkTicketOwner",
            "chunk_ticket_owner()",
            "recipe",
        ),
        (
            "async_off_tick_planning",
            "PluginContext",
            "server()",
            "EventOwner",
            "event_owner()",
            "recipe",
        ),
        (
            "tick_budget_slicing",
            "GlobalRegionScheduler",
            "global_scheduler_mut()",
            "FoliaOwner",
            "folia_owner()",
            "recipe",
        ),
        (
            "dedicated_sqlite_wal_conn",
            "PluginContext",
            "config()",
            "EventOwner",
            "event_owner()",
            "recipe",
        ),
        (
            "chunked_purge",
            "PluginContext",
            "config()",
            "EventOwner",
            "event_owner()",
            "recipe",
        ),
    ];

    #[test]
    fn catalog_covers_eleven_hosts_and_seven_recipes_with_exact_metadata() {
        assert_eq!(all().len(), 18);
        assert_eq!(ids().len(), 18);
        for (id, host_trait, accessor, owner_type, owner_method, stability) in EXPECTED {
            let capability = find(id).unwrap_or_else(|| panic!("missing capability {id}"));
            assert_eq!(capability.host_trait, host_trait);
            assert!(
                capability.trait_path.ends_with(host_trait),
                "{} trait path {}",
                id,
                capability.trait_path
            );
            assert_eq!(capability.server_accessor, accessor);
            assert_eq!(capability.owner_type, owner_type);
            assert!(
                capability.owner_path.ends_with(owner_type),
                "{} owner path {}",
                id,
                capability.owner_path
            );
            assert_eq!(capability.owner_method, owner_method);
            assert_eq!(capability.api_stability, stability);
            assert!(!capability.cleanup_on_disable.is_empty());
            assert!(capability.cleanup_on_disable.contains("on_disable"));
            assert_eq!(
                capability.snippet.lines().count(),
                15,
                "{id} snippet must be 15 lines"
            );
            assert!(capability.snippet.contains(host_trait));
            assert!(capability.snippet.contains(accessor));
        }
    }

    #[test]
    fn recipes_document_required_lifecycle_patterns() {
        let multitick = find("multitick_scheduler")
            .unwrap_or_else(|| panic!("missing recipe"))
            .snippet;
        assert!(multitick.contains("run_at_fixed_rate"));
        assert!(multitick.contains("FoliaTaskId"));
        assert!(multitick.contains("on_disable"));
        assert!(multitick.contains("cancel(&owner, task)"));
        let persistence = find("crash_safe_persistence")
            .unwrap_or_else(|| panic!("missing recipe"))
            .snippet;
        assert!(persistence.contains("ConfigStore"));
        assert!(persistence.contains("load_raw"));
        assert!(persistence.contains("save_raw"));
        assert!(persistence.contains("dirty"));
        assert!(persistence.contains("PlayerQuitEvent"));
        assert!(persistence.contains("on_disable"));
        assert!(!persistence.contains("let _ = flush"));
        assert!(persistence.contains("store.error"));
        assert!(!persistence.contains("std::fs"));
        assert!(!persistence.contains("rename("));
        let persistence_capability =
            find("crash_safe_persistence").unwrap_or_else(|| panic!("missing recipe"));
        assert!(
            persistence_capability
                .cleanup_on_disable
                .contains("FileConfigStore")
        );
        let guard = find("world_uuid_guard")
            .unwrap_or_else(|| panic!("missing recipe"))
            .snippet;
        assert!(guard.contains("world_uuid"));
        assert!(guard.contains("WorldUuid::for_world_id"));
        assert!(guard.contains("with_world_by_uuid"));
        assert!(guard.contains("result?"));
        assert!(guard.contains("on_disable"));
        assert_eq!(
            find("world_uuid_guard")
                .unwrap_or_else(|| panic!("missing recipe"))
                .bridge_status,
            "partial"
        );
        assert_eq!(
            find("multitick_scheduler")
                .unwrap_or_else(|| panic!("missing recipe"))
                .bridge_status,
            "supported"
        );
        assert_eq!(
            find("crash_safe_persistence")
                .unwrap_or_else(|| panic!("missing recipe"))
                .bridge_status,
            "supported"
        );
        let async_planning = find("async_off_tick_planning")
            .unwrap_or_else(|| panic!("missing recipe"))
            .snippet;
        assert!(async_planning.contains("std::thread::spawn"));
        assert!(async_planning.contains("mpsc::channel"));
        assert!(async_planning.contains("Receiver"));
        assert!(async_planning.contains("try_recv"));
        assert!(async_planning.contains("on_disable"));
        assert_eq!(
            find("async_off_tick_planning")
                .unwrap_or_else(|| panic!("missing recipe"))
                .bridge_status,
            "supported"
        );
        let tick_slicing = find("tick_budget_slicing")
            .unwrap_or_else(|| panic!("missing recipe"))
            .snippet;
        assert!(
            tick_slicing.contains("const MAX_TICK_BUDGET: Duration = Duration::from_millis(8);")
        );
        assert!(tick_slicing.contains("Instant::now"));
        assert!(tick_slicing.contains("on_disable"));
        assert_eq!(
            find("tick_budget_slicing")
                .unwrap_or_else(|| panic!("missing recipe"))
                .bridge_status,
            "supported"
        );
        let wal_conn = find("dedicated_sqlite_wal_conn")
            .unwrap_or_else(|| panic!("missing recipe"))
            .snippet;
        assert!(wal_conn.contains("rusqlite::Connection"));
        assert!(wal_conn.contains("PRAGMA journal_mode = WAL;"));
        assert!(wal_conn.contains("PRAGMA synchronous = NORMAL;"));
        assert!(wal_conn.contains("on_enable"));
        assert!(wal_conn.contains("on_disable"));
        assert_eq!(
            find("dedicated_sqlite_wal_conn")
                .unwrap_or_else(|| panic!("missing recipe"))
                .bridge_status,
            "supported"
        );
        let purge = find("chunked_purge")
            .unwrap_or_else(|| panic!("missing recipe"))
            .snippet;
        assert!(purge.contains("5_000"));
        assert!(purge.contains("DELETE FROM"));
        assert!(purge.contains("LIMIT"));
        assert!(purge.contains("PRAGMA wal_checkpoint(PASSIVE)"));
        assert!(purge.contains("PRAGMA journal_size_limit = 67108864"));
        assert!(purge.contains("on_disable"));
        assert!(
            find("chunked_purge")
                .unwrap_or_else(|| panic!("missing recipe"))
                .cleanup_on_disable
                .contains("on_disable")
        );
        assert_eq!(
            find("chunked_purge")
                .unwrap_or_else(|| panic!("missing recipe"))
                .bridge_status,
            "supported"
        );
        let partial_hosts = ["advancement", "chunk_world", "hologram", "network"];
        for capability in all() {
            if capability.api_stability != "recipe" {
                let expected = if partial_hosts.contains(&capability.id) {
                    "partial"
                } else {
                    "supported"
                };
                assert_eq!(capability.bridge_status, expected, "id {}", capability.id);
            }
        }
    }

    #[test]
    fn parse_csv_validates_deduplicates_and_reports_unknowns() {
        assert_eq!(
            parse_csv("display, effect,display").unwrap_or_default(),
            vec!["display".to_owned(), "effect".to_owned()]
        );
        assert!(parse_csv("").unwrap_or_default().is_empty());
        let error = parse_csv("display,not_a_host").err().unwrap_or_default();
        assert!(error.contains("unknown capability 'not_a_host'"));
        assert!(error.contains("batch"));
        assert!(parse_csv("display,,effect").is_err());
        let recipe_error = parse_csv("multitick_scheduler").err().unwrap_or_default();
        assert!(
            recipe_error.contains("lookup-only"),
            "unexpected: {recipe_error}"
        );
        assert_eq!(host_ids().len(), 11);
        assert!(!host_ids().contains(&"world_uuid_guard"));
        assert!(!host_ids().contains(&"async_off_tick_planning"));
        assert!(!host_ids().contains(&"tick_budget_slicing"));
        assert!(!host_ids().contains(&"dedicated_sqlite_wal_conn"));
        assert!(!host_ids().contains(&"chunked_purge"));
    }

    #[test]
    fn find_rejects_unknown_ids() {
        assert!(find("not_a_host").is_none());
        assert!(find("Batch").is_none());
    }

    #[test]
    fn search_matches_id_trait_summary_and_accessor_case_insensitively() {
        assert_eq!(
            search_capabilities("DISPLAY")
                .iter()
                .map(|capability| capability.id)
                .collect::<Vec<_>>(),
            vec!["display"]
        );
        assert!(
            search_capabilities("BatchHost")
                .iter()
                .any(|capability| capability.id == "batch")
        );
        assert!(
            search_capabilities("packet budget")
                .iter()
                .any(|capability| capability.id == "effect")
        );
        assert!(
            search_capabilities("display_host()")
                .iter()
                .any(|capability| capability.id == "display")
        );
        assert!(
            search_capabilities("multitick")
                .iter()
                .any(|capability| capability.id == "multitick_scheduler")
        );
        assert!(search_capabilities("no-such-capability").is_empty());
        assert_eq!(search_capabilities("").len(), 18);
    }

    #[test]
    fn compat_matrix_reports_supported_hosts_and_bridge_gaps() {
        let matrix = compat_matrix();
        let rows = matrix.as_array().cloned().unwrap_or_default();
        assert_eq!(rows.len(), 18);
        for row in rows {
            assert_eq!(row["live_server_host"], "supported");
            let id = row["id"].as_str().unwrap_or_default();
            let capability = find(id).unwrap_or_else(|| panic!("missing capability {id}"));
            assert_eq!(row["trait_name"], capability.host_trait);
            assert_eq!(row["owner_method"], capability.owner_method);
            assert_eq!(
                row["sunrise_sdk_bridge"], capability.bridge_status,
                "id {id}"
            );
        }
    }
}
