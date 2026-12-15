//! Accurate SDK 8.1.2 metadata for the eleven owner-bound host capabilities.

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
}

pub const CAPABILITIES: [Capability; 11] = [
    Capability {
        id: "batch",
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
        title: "TextDisplay holograms",
        description: "Spawn, update, and remove owner-bound TextDisplay holograms rendered through the host's packet budget.",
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
];

pub fn all() -> &'static [Capability] {
    &CAPABILITIES
}

pub fn find(id: &str) -> Option<&'static Capability> {
    CAPABILITIES.iter().find(|capability| capability.id == id)
}

pub fn ids() -> Vec<&'static str> {
    CAPABILITIES
        .iter()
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
        if find(id).is_none() {
            return Err(format!(
                "unknown capability '{id}'; valid capabilities: {}",
                ids().join(", ")
            ));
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

    const EXPECTED: [(&str, &str, &str, &str, &str, &str); 11] = [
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
    ];

    #[test]
    fn catalog_covers_all_eleven_hosts_with_exact_sdk_metadata() {
        assert_eq!(all().len(), 11);
        assert_eq!(ids().len(), 11);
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
                "{} snippet must be 15 lines",
                id
            );
            assert!(capability.snippet.contains(host_trait));
            assert!(capability.snippet.contains(accessor));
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
    }

    #[test]
    fn find_rejects_unknown_ids() {
        assert!(find("not_a_host").is_none());
        assert!(find("Batch").is_none());
    }
}
